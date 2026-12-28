use super::*;

fn redirect(fd: i32, to: i32, error: &[u8]) {
    if fd < 0 || unsafe { sys::dup2(fd, to) } < 0 { die(failure(), &[error, b": ", &sys::strerr(sys::errno())]); }
    if fd != to { unsafe { sys::close(fd) }; }
}

fn append() -> (i32, Vec<u8>) {
    let open = |p: &[u8]| unsafe { sys::open(sys::cstr(p).as_ptr(), sys::O_WRONLY | sys::O_CREAT | sys::O_APPEND, 0o600) };
    let file = b"nohup.out";
    let fd = open(file);
    if fd >= 0 { return (fd, named(file)); }
    let e = sys::errno();
    let error = |p: &[u8], e| say(&[b"failed to open ", &named(p), b": ", &sys::strerr(e)]);
    if let Some(home) = rt::getenv(b"HOME") {
        let n = home.iter().rposition(|&c| c != b'/').map_or(0, |i| i + 1);
        let path = [&home[..n], if home.is_empty() { b"" } else { b"/" }, file].concat();
        let fd = open(&path);
        if fd >= 0 { return (fd, named(&path)); }
        let why = sys::errno();
        error(file, e);
        error(&path, why);
    } else { error(file, e); }
    cli::exit(failure())
}

pub(super) fn run(args: Args) -> i32 {
    let mut o = options(args, b"", &[HELP, VERSION]);
    if let Some((c, _)) = o.next() {
        return match c {
            256 | 257 => info(c, b"Usage: nohup COMMAND [ARG]...\nIgnore hangups. Replace terminal input, append terminal output to nohup.out here or in $HOME, and redirect terminal errors to output.\n"),
            _ => o.invalid(c),
        };
    }
    let Some(&cmd) = o.free.first() else { mistake(&[b"missing operand"]); };
    let tty = |fd| unsafe { sys::isatty(fd) != 0 };
    let input = tty(0);
    let output = tty(1);
    let closed = !output && sys::errno() == 9;
    let error = tty(2);
    let note = |msg: &[u8]| {
        if sys::write_all(2, &[cli::base(cli::name()), b": ", msg, b"\n"].concat()).is_err() { cli::exit(failure()); }
    };
    let prefix: &[u8] = if input { b"ignoring input and " } else { b"" };
    if input {
        let fd = unsafe { sys::open(c"/dev/null".as_ptr().cast(), sys::O_WRONLY, 0) };
        redirect(fd, 0, b"failed to render standard input unusable");
    }
    let mut target = 1;
    if output || closed && error {
        let old = unsafe { sys::umask(0) };
        let (fd, path) = append();
        unsafe { sys::umask(old) };
        if output { redirect(fd, 1, b"failed to redirect standard output"); } else { target = fd; }
        note(&[prefix, b"appending output to ", &path].concat());
    } else if input && !error { note(b"ignoring input"); }
    let mut saved = -1;
    if error {
        if !output { note(&[prefix, b"redirecting standard error to standard output"].concat()); }
        // Report an exec failure to the original terminal.
        saved = unsafe { sys::fcntl(2, sys::F_DUPFD_CLOEXEC, 3) };
        if unsafe { sys::dup2(target, 2) } < 0 { die(failure(), &[b"failed to redirect standard error: ", &sys::strerr(sys::errno())]); }
        if closed { unsafe { sys::close(target) }; }
    }
    sys::set_signal(1, 1);
    let e = exec(&o.free, None, None);
    if saved >= 0 { unsafe { sys::dup2(saved, 2) }; }
    failed(cmd, e)
}
