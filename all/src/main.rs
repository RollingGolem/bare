// Tools with the same security label share one executable.
#![no_std]
#![no_main]
extern crate alloc;
use bare::{cli, path, rt, sys};
bare::program!(main, true);

type Main = fn(&[&'static [u8]]) -> i32;
// The package uses these same groups to install links and restore the previous programs.
type Tool = (&'static str, &'static str, Main);
static TOOLS: &[Tool] = &[
    ("[", "coreutils", files::values::main),
    ("arch", "coreutils", files::identity::main),
    ("awk", "alias", awk::main),
    ("b2sum", "coreutils", files::checksum::main),
    ("base32", "coreutils", files::streams::main),
    ("base64", "coreutils", files::streams::main),
    ("basename", "coreutils", files::names::main),
    ("basenc", "coreutils", files::streams::main),
    ("bc", "bc", bc::main),
    ("bunzip2", "alias", bzip2::main),
    ("bzcat", "alias", bzip2::main),
    ("bzip2", "bzip2", bzip2::main),
    ("cat", "coreutils", files::cat::main),
    ("chgrp", "coreutils", files::mode::main),
    ("chmod", "coreutils", files::mode::main),
    ("chown", "coreutils", files::mode::main),
    ("cksum", "coreutils", files::checksum::main),
    ("clear", "ncurses", files::terminal::main),
    ("cmp", "diffutils", diff::main),
    ("column", "util-linux", files::column::main),
    ("comm", "coreutils", files::comm::main),
    ("convert", "alias", image::main),
    ("cp", "coreutils", files::transfer::main),
    ("cpio", "cpio", files::cpio::main),
    ("csplit", "coreutils", files::lines::main),
    ("curl", "curl", curl::main),
    ("cut", "coreutils", files::cut::main),
    ("date", "coreutils", files::date::main),
    ("dd", "coreutils", files::streams::main),
    ("df", "coreutils", files::df::main),
    ("diff", "diffutils", diff::main),
    ("diff3", "diffutils", diff::main),
    ("dir", "coreutils", files::ls::main),
    ("dircolors", "coreutils", files::dircolors::main),
    ("dirname", "coreutils", files::names::main),
    ("du", "coreutils", files::du::main),
    ("echo", "coreutils", files::values::main),
    ("egrep", "bundled", grep::main),
    ("env", "coreutils", files::exec::main),
    ("expand", "coreutils", files::expand::main),
    ("expr", "coreutils", files::values::main),
    ("false", "coreutils", files::values::main),
    ("fd", "fd-find", fd::main),
    ("ffmpeg", "ffmpeg", ffmpeg::main),
    ("ffprobe", "ffmpeg", media::main),
    ("fgrep", "bundled", grep::main),
    ("file", "file", files::file::main),
    ("find", "bundled", find::main),
    ("findmnt", "util-linux-core", files::mounts::main),
    ("flock", "util-linux-core", files::util::main),
    ("fmt", "coreutils", files::lines::main),
    ("fold", "coreutils", files::lines::main),
    ("free", "procps-ng", files::procs::main),
    ("fuser", "psmisc", files::psmisc::main),
    ("gawk", "gawk", awk::main),
    ("git", "git-core", git::main),
    ("grep", "bundled", grep::main),
    ("groups", "coreutils", files::identity::main),
    ("gtar", "alias", tar::main),
    ("gunzip", "gzip", archive::main),
    ("gzip", "gzip", archive::main),
    ("head", "coreutils", files::head::main),
    ("hostid", "coreutils", files::identity::main),
    ("id", "coreutils", files::identity::main),
    ("identify", "alias", image::main),
    ("install", "coreutils", files::transfer::main),
    ("ionice", "util-linux-core", files::util::main),
    ("join", "coreutils", files::join::main),
    ("journalctl", "!systemd", separate),
    ("jq", "jq", jq::main),
    ("kill", "util-linux-core", files::util::main),
    ("ldd", "glibc-common", files::exec::main),
    ("less", "less", files::pager::main),
    ("link", "coreutils", files::paths::main),
    ("ln", "coreutils", files::paths::main),
    ("logname", "coreutils", files::identity::main),
    ("look", "util-linux", files::util::main),
    ("ls", "coreutils", files::ls::main),
    ("lscpu", "util-linux", files::lscpu::main),
    ("lslocks", "util-linux", files::mounts::main),
    ("lsof", "lsof", files::lsof::main),
    ("magick", "ImageMagick", image::main),
    ("md5sum", "coreutils", files::checksum::main),
    ("mkdir", "coreutils", files::paths::main),
    ("mkfifo", "coreutils", files::paths::main),
    ("mknod", "coreutils", files::paths::main),
    ("mktemp", "coreutils", files::paths::main),
    ("montage", "alias", image::main),
    ("more", "util-linux-core", files::pager::main),
    ("mv", "coreutils", files::transfer::main),
    ("nice", "coreutils", files::exec::main),
    ("nl", "coreutils", files::lines::main),
    ("nm", "binutils", files::objects::main),
    ("nohup", "coreutils", files::exec::main),
    ("nproc", "coreutils", files::procs::main),
    ("numfmt", "coreutils", files::values::main),
    ("nvidia-smi", "!xorg-x11-drv-nvidia-cuda", separate),
    ("objdump", "binutils", files::objdump::main),
    ("od", "coreutils", files::streams::main),
    ("paste", "coreutils", files::paste::main),
    ("patch", "patch", files::patch::main),
    ("pathchk", "coreutils", files::names::main),
    ("pdftotext", "poppler-utils", pdf::main),
    ("perf", "perf", perf::main),
    ("pgrep", "procps-ng", files::procs::main),
    ("pidof", "procps-ng", files::procs::main),
    ("pidwait", "procps-ng", files::procs::main),
    ("pinky", "coreutils", files::sessions::main),
    ("pkill", "procps-ng", files::procs::main),
    ("pr", "coreutils", files::lines::main),
    ("printenv", "coreutils", files::exec::main),
    ("printf", "coreutils", files::values::main),
    ("ps", "procps-ng", files::procs::main),
    ("pstree", "psmisc", files::psmisc::main),
    ("pstree.x11", "alias", files::psmisc::main),
    ("ptx", "coreutils", files::lines::main),
    ("pwd", "coreutils", files::names::main),
    ("python", "alias", py::main),
    ("python3", "python3", py::main),
    ("readelf", "binutils", files::readelf::main),
    ("readlink", "coreutils", files::names::main),
    ("realpath", "coreutils", files::names::main),
    ("rev", "util-linux", files::column::main),
    ("rg", "bundled", grep::rg::main),
    ("rm", "coreutils", files::paths::main),
    ("rmdir", "coreutils", files::paths::main),
    ("rpm2archive", "rpm", archive::main),
    ("rpm2cpio", "alias", archive::main),
    ("rsync", "!rsync", separate),
    ("sdiff", "diffutils", diff::main),
    ("sed", "bundled", sed::main),
    ("seq", "coreutils", files::values::main),
    ("setsid", "util-linux-core", files::util::main),
    ("sha1sum", "coreutils", files::checksum::main),
    ("sha224sum", "coreutils", files::checksum::main),
    ("sha256sum", "coreutils", files::checksum::main),
    ("sha384sum", "coreutils", files::checksum::main),
    ("sha512sum", "coreutils", files::checksum::main),
    ("shuf", "coreutils", files::lines::main),
    ("size", "binutils", files::objects::main),
    ("sleep", "coreutils", files::sleep::main),
    ("sort", "coreutils", files::sort::main),
    ("split", "coreutils", files::lines::main),
    ("sqlite3", "sqlite", sqlite::main),
    ("ss", "iproute", files::sockets::main),
    ("stat", "coreutils", files::stat::main),
    ("stdbuf", "coreutils", files::exec::main),
    ("strings", "binutils", files::strings::main),
    ("stty", "coreutils", files::exec::main),
    ("sum", "coreutils", files::checksum::main),
    ("sync", "coreutils", files::streams::main),
    ("systemctl", "!systemd", separate),
    ("tac", "coreutils", files::lines::main),
    ("tail", "coreutils", files::tail::main),
    ("tar", "tar", tar::main),
    ("taskset", "util-linux-core", files::util::main),
    ("tee", "coreutils", files::streams::main),
    ("test", "coreutils", files::values::main),
    ("time", "time", files::exec::main),
    ("timeout", "coreutils", files::exec::main),
    ("top", "procps-ng", files::procs::main),
    ("touch", "coreutils", files::touch::main),
    ("tput", "ncurses", files::terminal::main),
    ("tr", "coreutils", files::tr::main),
    ("tree", "tree", files::tree::main),
    ("true", "coreutils", files::values::main),
    ("truncate", "coreutils", files::paths::main),
    ("tsort", "coreutils", files::lines::main),
    ("tty", "coreutils", files::exec::main),
    ("uname", "coreutils", files::identity::main),
    ("unexpand", "coreutils", files::unexpand::main),
    ("uniq", "coreutils", files::uniq::main),
    ("unlink", "coreutils", files::paths::main),
    ("unxz", "alias", xz::main),
    ("unzip", "unzip", archive::main),
    ("unzstd", "alias", archive::main),
    ("uptime", "procps-ng", files::procs::main),
    ("users", "coreutils", files::sessions::main),
    ("vdir", "coreutils", files::ls::main),
    ("vmstat", "procps-ng", files::procs::main),
    ("w", "procps-ng", files::procs::main),
    ("wc", "coreutils", files::wc::main),
    ("which", "which", files::which::main),
    ("who", "coreutils", files::sessions::main),
    ("whoami", "coreutils", files::identity::main),
    ("xargs", "bundled", find::xargs::main),
    ("xxd", "xxd", files::xxd::main),
    ("xz", "xz", xz::main),
    ("xzcat", "alias", xz::main),
    ("yes", "coreutils", files::values::main),
    ("zcat", "gzip", archive::main),
    ("zip", "zip", archive::main),
    ("zipinfo", "unzip", archive::main),
    ("zstd", "zstd", archive::main),
    ("zstdcat", "alias", archive::main),
    ("zstdmt", "alias", archive::main),
];

fn tool(name: &[u8]) -> Option<&'static Tool> {
    let base = cli::base(name);
    let key = if base.starts_with(b"git-") { b"git" } else { base };
    TOOLS.binary_search_by(|t| t.0.as_bytes().cmp(key)).ok().map(|i| &TOOLS[i])
}

// For explicit "bare NAME" calls. The usual /usr/bin/NAME needs no second exec.
fn separate(args: &[&'static [u8]]) -> i32 {
    let exe = path::readlink(b"/proc/self/exe").unwrap_or_default();
    let dir = if exe.is_empty() { b"/usr/bin" } else { path::dir(&exe) };
    let path = [dir, b"/", cli::base(args[0])].concat();
    if let (Some(a), Some(b)) = (sys::do_stat(&path, true), sys::do_stat(b"/proc/self/exe", true)) {
        if (a.dev, a.ino) != (b.dev, b.ino) {
            let mut argv: alloc::vec::Vec<_> = args.iter().map(|a| a.as_ptr()).collect();
            argv.push(core::ptr::null());
            unsafe { sys::execve(sys::cstr(&path).as_ptr(), argv.as_ptr(), rt::envp()); }
        }
    }
    cli::original(args)
}

fn list(args: &[&[u8]]) -> i32 {
    let raw = args.get(1) == Some(&&b"--list"[..]);
    let bad = args.len() > 1 && !raw || args.len() > 3;
    let mut out = alloc::vec::Vec::new();
    if !raw { out.extend(b"bare is these tools, by the names of links to it or as `bare NAME ...`:\n"); }
    let mut packages = alloc::vec::Vec::new();
    let mut prev = "";
    for &(name, group, _) in TOOLS {
        if prev >= name { cli::die(1, &[b"unordered tool list at ", name.as_bytes()]); }
        prev = name;
        let separate = group.starts_with('!');
        let group = group.trim_start_matches('!');
        let system = !matches!(group, "bundled" | "alias" | "trial");
        let include = match args.get(2).copied() {
            None => true,
            Some(b"system") => system,
            Some(b"separate") => separate,
            Some(b"shared") => !separate,
            Some(b"packages") => {
                if system && !packages.contains(&group) { packages.push(group); }
                false
            }
            Some(g) => group.as_bytes() == g,
        };
        if !raw || include { out.extend(name.as_bytes()); out.push(b'\n'); }
    }
    for package in packages { out.extend(package.as_bytes()); out.push(b'\n'); }
    if bare::sys::write_all(if bad { 2 } else { 1 }, &out).is_err() { return 1; }
    if bad { 127 } else { 0 }
}

unsafe fn main(argc: i32, argv: *const *const u8, envp: *const *const u8) -> i32 {
    let mut args = cli::args(argc, argv);
    // exec -a can name a different tool. The executable takes precedence.
    let file = cli::file(envp).unwrap_or_default();
    let mut selected = tool(file);
    if selected.is_none() && cli::base(file) != b"bare" {
        selected = bare::path::readlink(b"/proc/self/exe").ok().as_deref().and_then(tool);
    }
    if selected.is_none() { selected = args.first().and_then(|s| tool(s)); }
    if selected.is_none() && args.len() > 1 {
        selected = tool(args[1]);
        if selected.is_some() { args.remove(0); }
    }
    let Some(&(name, group, run)) = selected else { return list(&args) };
    let arg = args.first().copied().unwrap_or_default();
    cli::set_name(arg);
    let supported = cli::locale();
    if !matches!(group, "bundled" | "git-core" | "python3") && name != "python" && (!supported || cli::base(arg) != name.as_bytes()) {
        cli::set_name(name.as_bytes());
        cli::original(&args)
    }
    run(&args)
}
