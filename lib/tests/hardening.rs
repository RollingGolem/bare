// A static executable has no loader to enforce PT_GNU_RELRO for it.
use std::{fs, io::{Read, Write}, path::Path, process::{Command, Stdio}};

fn image(path: &Path) -> (u64, u64) {
    let b = fs::read(path).unwrap();
    assert_eq!(&b[..6], b"\x7fELF\x02\x01");
    let word = |i| u16::from_le_bytes(b[i..i + 2].try_into().unwrap()) as usize;
    let addr = |i| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    assert_eq!(word(16), 3, "{} must be PIE", path.display());
    let mut relro = None;
    let mut stack = false;
    for n in 0..word(56) {
        let at = addr(32) as usize + n * word(54);
        let flags = word(at + 4);
        match addr(at) as u32 {
            1 => assert_ne!(flags & 3, 3, "writable executable segment"),
            3 => panic!("unexpected ELF interpreter"),
            0x6474e551 => stack = flags & 1 == 0,
            0x6474e552 => relro = Some((addr(at + 16), addr(at + 40))),
            _ => (),
        }
    }
    assert!(stack);
    relro.filter(|&(_, len)| len != 0).expect("missing RELRO")
}

#[test]
fn static_pie_protects_relocations_before_dispatch() {
    let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../bin");
    let separate = Command::new(bin.join("bare")).args(["--list", "separate"]).output().unwrap();
    assert!(separate.status.success());
    for tool in std::str::from_utf8(&separate.stdout).unwrap().lines() { image(&bin.join(tool)); }
    let exe = bin.join("bare").canonicalize().unwrap();
    let (at, len) = image(&exe);
    let mut child = Command::new(bin.join("cat")).env("BARE_ONLY", "1")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.as_mut().unwrap().write_all(b"x").unwrap();
    child.stdout.as_mut().unwrap().read_exact(&mut [0]).unwrap();
    let maps = fs::read_to_string(format!("/proc/{}/maps", child.id())).unwrap();
    assert!(child.wait().unwrap().success());
    let ranges: Vec<_> = maps.lines().filter(|line| line.ends_with(exe.to_str().unwrap())).map(|line| {
        let mut fields = line.split_ascii_whitespace();
        let (a,b) = fields.next().unwrap().split_once('-').unwrap();
        (u64::from_str_radix(a,16).unwrap(), u64::from_str_radix(b,16).unwrap(), fields.next().unwrap())
    }).collect();
    let start = ranges[0].0 + at;
    assert!(ranges.iter().any(|&(a,b,mode)| a <= start && b >= start + len && mode == "r--p"), "{ranges:?}");
}
