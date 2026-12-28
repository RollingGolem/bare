// Build the multicall binary first. Uses private files and a closed pipe.
use std::{fs, io::{self, Read, Write}, process::Command};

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
    ] {
        fs::write(&log, "before").unwrap();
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
        let observed = (left, fs::read_to_string(&log).unwrap(), result.stdout);
        assert_eq!(observed, if status == 125 {
            ("input".into(), "before".into(), vec![])
        } else {
            ("".into(), "before!".into(), b"input\n".to_vec())
        });
    }
    fs::remove_file(log).unwrap();
    fs::remove_dir(dir).unwrap();
}
