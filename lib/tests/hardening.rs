// A static executable has no loader to enforce PT_GNU_RELRO for it.
use std::{fs, io::{Read, Write}, os::unix::fs::MetadataExt, path::{Path, PathBuf}, process::{Command, Stdio}};

fn image(path: &Path) -> (u64, u64) {
    let b = fs::read(path).unwrap();
    assert_eq!(&b[..6], b"\x7fELF\x02\x01");
    let word = |i| u16::from_le_bytes(b[i..i + 2].try_into().unwrap()) as usize;
    let addr = |i| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    assert_eq!(word(16), 3, "{} must be PIE", path.display());
    let mut relro = None;
    let mut stack = false;
    let mut dynamic = None;
    for n in 0..word(56) {
        let at = addr(32) as usize + n * word(54);
        let flags = word(at + 4);
        match addr(at) as u32 {
            1 => assert_ne!(flags & 3, 3, "writable executable segment"),
            2 => {
                let off = addr(at + 8) as usize;
                let size = addr(at + 32) as usize;
                let now = (off..off + size).step_by(16).any(|i| match addr(i) {
                    30 => addr(i + 8) & 8 != 0,         // DF_BIND_NOW
                    0x6ffffffb => addr(i + 8) & 1 != 0, // DF_1_NOW
                    _ => false,
                });
                assert!(now, "missing BIND_NOW on {}", path.display());
                dynamic = Some((addr(at + 16), addr(at + 40)));
            }
            3 => panic!("unexpected ELF interpreter"),
            0x6474e551 => stack = flags & 1 == 0,
            0x6474e552 => relro = Some((addr(at + 16), addr(at + 40))),
            _ => (),
        }
    }
    assert!(stack);
    let (start, len) = relro.expect("missing RELRO");
    let (at, size) = dynamic.expect("missing dynamic section");
    assert!(start <= at && at + size <= start + len, "dynamic section outside RELRO");
    (start, len)
}

#[test]
fn static_pie_protects_relocations_before_dispatch() {
    let bin = std::env::var_os("OURS").map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../bin"));
    let separate = Command::new(bin.join("bare")).args(["--list", "separate"]).output().unwrap();
    assert!(separate.status.success());
    for tool in std::str::from_utf8(&separate.stdout).unwrap().lines() { image(&bin.join(tool)); }
    for tool in ["agentsh", "tasks"] { if bin.join(tool).exists() { image(&bin.join(tool)); } }
    let (at, len) = image(&bin.join("bare"));
    let expected = bin.join("bare").metadata().unwrap();
    let mut child = Command::new(bin.join("cat")).env("BARE_ONLY", "1")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.as_mut().unwrap().write_all(b"x").unwrap();
    child.stdout.as_mut().unwrap().read_exact(&mut [0]).unwrap();
    // The RPM uses hard links, so Linux may name the mapping after the applet.
    let proc = PathBuf::from(format!("/proc/{}", child.id()));
    let exe = fs::read_link(proc.join("exe")).unwrap();
    let actual = proc.join("exe").metadata().unwrap();
    let maps = fs::read_to_string(proc.join("maps")).unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!((actual.dev(), actual.ino()), (expected.dev(), expected.ino()));
    for line in maps.lines() {
        let mode = line.split_ascii_whitespace().nth(1).unwrap();
        assert!(!mode.contains("wx"), "{line}");
        if line.ends_with("[stack]") { assert!(!mode.contains('x'), "{line}"); }
    }
    let ranges: Vec<_> = maps.lines().filter(|line| line.ends_with(exe.to_str().unwrap())).map(|line| {
        let mut fields = line.split_ascii_whitespace();
        let (a,b) = fields.next().unwrap().split_once('-').unwrap();
        (u64::from_str_radix(a,16).unwrap(), u64::from_str_radix(b,16).unwrap(), fields.next().unwrap())
    }).collect();
    let start = ranges.first().expect("no executable mapping").0 + at;
    assert!(ranges.iter().any(|&(a,b,mode)| a <= start && b >= start + len && mode == "r--p"), "{ranges:?}");
}
