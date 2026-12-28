// Ask the installed loaders which libraries they actually resolve, including hwcaps and RUNPATH.
use super::*;
use bare::{fs, proc};
use core::ptr::null;

const LOADERS: &[&[u8]] = &[b"/lib64/ld-linux-x86-64.so.2\0", b"/lib/ld-linux.so.2\0", b"/libx32/ld-linux-x32.so.2\0"];

// Never execute the operand or its PT_INTERP. Relay the trace over a pipe for SELinux terminals.
fn loader(ld: &[u8], file: &[u8], trace: Option<&[*const u8]>) -> i32 {
    let Some((r, w)) = sys::pipe() else { return 1 };
    let read = fs::Fd(r);
    let write = fs::Fd(w);
    let pid = unsafe { sys::fork() };
    if pid == 0 {
        unsafe {
            if sys::dup2(w, 1) < 0 || trace.is_some() && sys::dup2(w, 2) < 0 { sys::_exit(1); }
            let verify = [ld.as_ptr(), c"--verify".as_ptr().cast(), file.as_ptr(), null()];
            let run = [ld.as_ptr(), file.as_ptr(), null()];
            let (argv, envp) = match trace {
                Some(vars) => (run.as_ptr(), vars.as_ptr()),
                None => (verify.as_ptr(), rt::ENVP),
            };
            sys::execve(ld.as_ptr(), argv, envp);
            sys::_exit(127);
        }
    }
    if pid < 0 { return 1; }
    drop(write);
    let mut buf = [0; 8192];
    let mut failed = false;
    loop {
        let n = unsafe { sys::read(read.0, buf.as_mut_ptr(), buf.len()) };
        if n < 0 && sys::errno() == sys::EINTR { continue; }
        if n <= 0 { failed |= n < 0; break; }
        if trace.is_some() && !failed { failed = sys::write_all(1, &buf[..n as usize]).is_err(); }
    }
    drop(read);
    let (got, status) = proc::wait(pid);
    if failed || got != pid { 1 } else { proc::exit_status(status) }
}

fn one(file: &[u8], vars: &[*const u8]) -> bool {
    let Some(st) = sys::do_stat(file, true) else { say(&[file, b": No such file or directory"]); return false; };
    if fs::kind(&st) != sys::S_IFREG { say(&[file, b": not regular file"]); return false; }
    let path = sys::cstr(file);
    if unsafe { sys::access(path.as_ptr(), 4) } != 0 {
        say(&[b"error: you do not have read permission for \x60", file, b"'"]);
        return false;
    }
    if unsafe { sys::access(path.as_ptr(), 1) } != 0 {
        say(&[b"warning: you do not have execution permission for \x60", file, b"'"]);
    }
    let mut status = 1;
    for ld in LOADERS {
        if unsafe { sys::access(ld.as_ptr(), 1) } != 0 { continue; }
        status = loader(ld, &path, None);
        if matches!(status, 0 | 2) { return loader(ld, &path, Some(vars)) == 0; }
    }
    if status != 1 { say(&[format!("exited with unknown exit code ({status})").as_bytes()]); cli::exit(1); }
    let _ = sys::write_all(2, b"\tnot a dynamic executable\n");
    false
}

pub(super) fn run(args: Args) -> i32 {
    let (mut warn, mut bind, mut verbose, mut unused) = (false, false, false, false);
    let mut files = &args[1..];
    while let Some((&word, tail)) = files.split_first() {
        let long = |key: &[u8]| word.starts_with(b"--") && word.len() > 2 && key.starts_with(&word[2..]);
        if word == b"--" { files = tail; break; }
        if !word.starts_with(b"-") { break; }
        if word == b"-d" || long(b"data-relocs") { warn = true; }
        else if word == b"-r" || long(b"function-relocs") { warn = true; bind = true; }
        else if word == b"-u" || long(b"unused") { unused = true; }
        else if word == b"-v" || long(b"verbose") && word.len() >= 6 { verbose = true; }
        else { cli::original(args); }
        files = tail;
    }
    if files.is_empty() || [b"BASH_ENV".as_slice(), b"LD_DEBUG", b"LD_TRACE_LOADED_OBJECTS", b"LD_AUDIT"].iter().any(|k| rt::getenv(k).is_some()) {
        cli::original(args);
    }
    let mut vars = env::changed(false, &[b"LD_WARN", b"LD_BIND_NOW", b"LD_VERBOSE"], &[]);
    vars.push(b"LD_TRACE_LOADED_OBJECTS=1\0");
    vars.push(if warn { b"LD_WARN=yes\0" } else { b"LD_WARN=\0" });
    vars.push(if bind { b"LD_BIND_NOW=yes\0" } else { b"LD_BIND_NOW=\0" });
    vars.push(if verbose { b"LD_VERBOSE=yes\0" } else { b"LD_VERBOSE=\0" });
    if unused { vars.push(b"LD_DEBUG=unused\0"); }
    let envp: Vec<_> = vars.iter().map(|s| s.as_ptr()).chain([null()]).collect();
    sys::set_signal(sys::SIGCHLD, 0);
    let mut failed = false;
    for &name in files {
        if files.len() > 1 { cli::write(&[name, b":\n"].concat()); }
        let prefixed;
        let file = if !name.contains(&b'/') || name.starts_with(b"-") {
            prefixed = [b"./".as_slice(), name].concat();
            &prefixed
        } else { name };
        failed |= !one(file, &envp);
    }
    failed as i32
}
