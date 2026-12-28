// Build the multicall binary first. Uses private files and a closed pipe.
use std::{fs, io::{self, Read, Write}, os::unix::fs::MetadataExt, process::Command};

#[test]
fn handoff_preserves_input_and_never_publishes_a_prefix() {
    let dir = std::env::temp_dir().join(format!("bare-python-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let log = dir.join("log");
    for (suffix, native_only, status) in [
        ("", true, 0),
        ("; list({1,2})", true, 125),
        ("; import os; os.path.getsize('log'); list({1,2})", true, 125),
        ("; print('live', flush=True); list({1,2})", true, 125),
        ("; list({1,2})", false, 0),
        ("; import os; os.write(2, b'once'); list({1,2})", false, 0),
    ] {
        fs::write(&log, "before").unwrap();
        let before = log.metadata().unwrap();
        let (mut input, mut writer) = io::pipe().unwrap();
        writer.write_all(b"input").unwrap();
        drop(writer);
        let mut cmd = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../bin/python3"));
        cmd.current_dir(&dir).env_clear().env("LC_ALL", "C.UTF-8").stdin(input.try_clone().unwrap());
        if native_only { cmd.env("BARE_PY_ONLY", "1"); }
        let code = format!("import sys; print(sys.stdin.read()); open('log','a').write('!'){suffix}");
        let result = cmd.args(["-c", &code]).output().unwrap();
        let mut left = String::new();
        input.read_to_string(&mut left).unwrap();
        assert_eq!(result.status.code(), Some(status), "{result:?}");
        if status == 125 {
            let now = log.metadata().unwrap();
            assert_eq!((now.ino(), now.ctime(), now.ctime_nsec()), (before.ino(), before.ctime(), before.ctime_nsec()));
        }
        if suffix.contains("os.write") { assert_eq!(result.stderr, b"once"); }
        let observed = (left, fs::read_to_string(&log).unwrap(), result.stdout);
        assert_eq!(observed, if status == 125 {
            ("input".into(), "before".into(), vec![])
        } else {
            ("".into(), "before!".into(), b"input\n".to_vec())
        });
    }
    // Invalid file options must not stage a truncation. CPython owns those errors.
    for code in [
        "open('log','wbb')", "open('log','wb',encoding='utf8')",
        "open('log','w',mode='r')", "open('log','a',newline='\\r\\n')",
        "from pathlib import Path; Path('log').write_bytes(b'x',1)",
    ] {
        let r = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../bin/python3"))
            .current_dir(&dir).env_clear().env("BARE_PY_ONLY", "1")
            .args(["-c", code]).output().unwrap();
        assert_eq!(r.status.code(), Some(125), "{code}");
        assert_eq!(fs::read_to_string(&log).unwrap(), "before!");
    }
    // A failed stdout flush happens after the append. Replaying would append twice.
    let r = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../bin/python3"))
        .current_dir(&dir).env_clear().stdout(fs::OpenOptions::new().write(true).open("/dev/full").unwrap())
        .args(["-c", "open('log','a').write('!'); print(1)"]).output().unwrap();
    assert_eq!(r.status.code(), Some(120));
    assert_eq!(fs::read_to_string(&log).unwrap(), "before!!");
    // A normal file can also be a live stream for this process.
    let alias = fs::OpenOptions::new().append(true).open(&log).unwrap();
    let r = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../bin/python3"))
        .current_dir(&dir).env_clear().env("BARE_PY_ONLY", "1").stdout(alias)
        .args(["-c", "open('log','w').write('wrong')"]).output().unwrap();
    assert_eq!(r.status.code(), Some(125));
    assert_eq!(fs::read_to_string(&log).unwrap(), "before!!");
    fs::remove_file(log).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn live_socket_is_left_to_the_original() {
    use std::{net::Shutdown, os::{fd::OwnedFd, unix::net::UnixStream}};
    for native in [true, false] {
        let (mut peer, mut input) = UnixStream::pair().unwrap();
        peer.write_all(b"message").unwrap();
        peer.shutdown(Shutdown::Write).unwrap();
        let mut cmd = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../bin/python3"));
        cmd.env_clear().stdin(OwnedFd::from(input.try_clone().unwrap()))
            .stdout(OwnedFd::from(input.try_clone().unwrap()));
        if native { cmd.env("BARE_PY_ONLY", "1"); }
        let r = cmd.args(["-c", "import sys; print(sys.stdin.read()); list({1,2})"]).output().unwrap();
        assert_eq!(r.status.code(), Some(if native { 125 } else { 0 }), "{r:?}");
        let mut unread = String::new();
        input.read_to_string(&mut unread).unwrap();
        assert_eq!(unread, if native { "message" } else { "" });
        input.shutdown(Shutdown::Write).unwrap();
        let mut reply = String::new();
        peer.read_to_string(&mut reply).unwrap();
        assert_eq!(reply, if native { "" } else { "message\n" });
    }
}

#[test]
fn caught_errors_release_callback_borrows_and_unwind_compiled_calls() {
    let code = r#"
def key(i):
    if i == 3: raise ValueError(i)
    return i
def recurse(n):
    if not n: return 1
    return 1 + recurse(n - 1)
def values():
    for i in range(100):
        yield key(i)
v = [5, 3, 2]
s = 0
for j in range(160):
    try: v.sort(key=key)
    except ValueError as e: s += e.args[0]
    g = values()
    try: sum(g)
    except ValueError: s += next(g, -1)
    try: recurse(2000)
    except RecursionError: s += recurse(2)
print(v, s)
"#;
    let result = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../bin/python3"))
        .env_clear().env("LC_ALL", "C.UTF-8").env("BARE_PY_ONLY", "1")
        .args(["-c", code]).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"[5, 3, 2] 800\n");
    assert!(result.stderr.is_empty());
}
