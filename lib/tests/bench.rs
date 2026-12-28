// From the repository root, run target/release/examples/bench [TOOL ...].
// N pairs, alternating the order after a correctness check. Never time a handoff.
#![no_std]
#![no_main]
#[macro_use]
extern crate alloc;
use bare::{cli, prelude::*, rt, sys};
use core::{ptr, str};
mod measure;
bare::program!(main, false);

fn env(key: &[u8]) -> Option<&'static str> { str::from_utf8(rt::getenv(key)?).ok() }
fn open(path: &str, flags: i32) -> i32 {
    let fd = unsafe { sys::open(sys::cstr(path.as_bytes()).as_ptr(), flags | sys::O_CLOEXEC, 0o600) };
    assert!(fd >= 0, "{path}");
    fd
}
fn close(fd: i32) { unsafe { sys::close(fd); } }
fn mkdir(name: &str) {
    assert_eq!(unsafe { rt::call(83, sys::cstr(name.as_bytes()).as_ptr() as usize, 0o700, 0, 0, 0, 0) }, 0);
}
fn create(name: &str) -> i32 { open(name, sys::O_WRONLY | sys::O_CREAT | sys::O_TRUNC) }
fn write(path: &str, data: &[u8]) {
    let fd = create(path);
    sys::write_all(fd, data).unwrap();
    close(fd);
}
fn cleanup(path: &str) {
    unsafe {
        let d = sys::opendir(sys::cstr(path.as_bytes()).as_ptr());
        assert!(!d.is_null());
        loop {
            let e = sys::readdir(d);
            if e.is_null() { break; }
            let name = sys::from_c(ptr::addr_of!((*e).name).cast());
            if matches!(&name[..], b"." | b"..") { continue; }
            let p = [path.as_bytes(), b"/", &name, b"\0"].concat();
            assert_eq!(rt::call(if (*e).typ == 4 { 84 } else { 87 }, p.as_ptr() as usize, 0, 0, 0, 0, 0), 0);
        }
        sys::closedir(d);
    }
}
fn archives(mut text: &[u8]) {
    let len = (text.len() as u32).to_le_bytes();
    let crc = bare::crc::Mode::new(false, true).crc32b(0, text).to_le_bytes();
    let mut body = Vec::new();
    zip::Encoder::default().deflate(&mut text, 6, &mut |b| { body.extend_from_slice(b); Some(()) }).unwrap();
    write("text.gz", &[&b"\x1f\x8b\x08\0\0\0\0\0\0\x03"[..], &body, &crc, &len].concat());
    // One DEFLATE member shared by the local header and the ZIP directory.
    let size = (body.len() as u32).to_le_bytes();
    let fields = [&b"\x14\0\0\0\x08\0\0\0\x21\x50"[..], &crc, &size, &len, b"\x04\0\0\0"].concat();
    let local = [b"PK\x03\x04".as_slice(), &fields, b"text", &body].concat();
    let central = [b"PK\x01\x02\x14\x03".as_slice(), &fields, &[0; 14], b"text"].concat();
    let end = [b"PK\x05\x06\0\0\0\0\x01\0\x01\0".as_slice(), &(central.len() as u32).to_le_bytes(), &(local.len() as u32).to_le_bytes(), b"\0\0"].concat();
    write("text.zip", &[local, central, end].concat());
}
fn report(pages: usize) {
    let mut file = b"%PDF-1.4\n%\xff\xff\xff\xff\n".to_vec();
    let mut rows = String::from("0000000000 65535 f \n");
    let mut id = 0;
    let mut object = |body: &[u8]| {
        rows.push_str(&format!("{:010} 00000 n \n", file.len()));
        id += 1;
        file.extend(format!("{id} 0 obj\n").as_bytes());
        file.extend(body);
        file.extend(b"\nendobj\n");
    };
    object(b"<< /Type /Catalog /Pages 2 0 R >>");
    let kids: String = (0..pages).map(|i| format!("{} 0 R ", 4 + 2*i)).collect();
    object(format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>").as_bytes());
    object(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    for i in 1..=pages {
        object(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>", 3+2*i).as_bytes());
        let mut text = String::from("BT /F1 11 Tf 46 736 Td 13 TL ");
        for j in 1..=52 { text.push_str(&format!("(Page {i} line {j} - The quick brown fox jumps over the lazy dog.) Tj T* ")); }
        text.push_str("ET");
        let mut compressed = vec![0x78, 0x9c];
        zip::Encoder::default().deflate(&mut text.as_bytes(), 6, &mut |b| { compressed.extend(b); Some(()) }).unwrap();
        compressed.extend(zip::adler32(1, text.as_bytes()).to_be_bytes());
        object(&[format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", compressed.len()).as_bytes(), &compressed, b"\nendstream"].concat());
    }
    let count = id + 1;
    file.extend(format!("xref\n0 {count}\n{rows}trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n", file.len()).as_bytes());
    write("report.pdf", &file);
}
// One cycles event, a COMM record and weighted samples on two CPUs.
fn perf(samples: u64) {
    let size = 24 + 48 * samples;
    let mut data = b"PERFILE2".to_vec();
    data.extend([104, 80, 104, 80, 184, size, 0, 0, 128, 0, 0, 0].into_iter().flat_map(u64::to_le_bytes));
    data.extend([0, 64].into_iter().flat_map(u32::to_le_bytes));
    data.extend([0, 1, 0x187].into_iter().flat_map(u64::to_le_bytes));
    data.resize(184, 0);
    data.extend([3, 24 << 16, 42, 42].into_iter().flat_map(u32::to_le_bytes));
    data.extend(b"worker\0\0");
    for i in 0..samples {
        data.extend([9, 2 | 48 << 16].into_iter().flat_map(u32::to_le_bytes));
        data.extend([64 + 8 * (i % 32), 42 | 42 << 32, 1_000_000_000 + 1000 * i, i % 2, 1 + i % 7]
            .into_iter().flat_map(u64::to_le_bytes));
    }
    data.extend([200 + size, 8, 2 | 2 << 32].into_iter().flat_map(u64::to_le_bytes));
    write("perf.data", &data);
}
// Generate in a child so its pages never set a lower bound for measured RSS.
fn fixtures() {
    let pid = unsafe { sys::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        let mut text = String::new();
        let mut keys = String::new();
        let mut records = String::new();
        let mut numbers = String::new();
        let mut pairs = String::new();
        for i in 0..32768 {
            let k = (i * 7919) % 32768;
            let level = if i % 8 == 0 { "warn" } else { "info" };
            text.push_str(&format!("{level}:src/file-{k:05}.rs: line {} returned a result from the buffer\n", i % 317));
            records.push_str(&format!("{{\"level\":\"{level}\",\"path\":\"src/file-{k:05}.rs\",\"n\":{i}}}\n"));
            keys.push_str(&format!("{i:05} value-{k}\n"));
            numbers.push_str(&format!("{k}\n"));
            pairs.push_str(&format!("{i} {}\n", i + 1));
        }
        write("text", text.as_bytes());
        archives(text.as_bytes());
        report(50);
        perf(16384);
        write("aliases", b"alias ll='ls -l'\nbuild ()\n{\n    cargo build\n}\n");
        write("report.awk", b"BEGIN { FS = \":\" }\n/warn/ {\n print $2\n}\n");
        write("sum.awk", b"function sq(x) { return x*x }\n{ total+=sq($1) }\nEND { print total }\n");
        write("report.jq", b"def chosen($level): select(.level == $level); chosen(\"warn\") | .path\n");
        write("source", b"one\ntwo\nthree\n");
        write("change.diff", b"--- source\n+++ source\n@@ -1,3 +1,3 @@\n one\n-two\n+second\n three\n");
        write("calc.bc", b"scale=40; 4*a(1); sqrt(2); l(2); e(1); 1/7\n");
        write("small", &text.as_bytes()[..8192]);
        write("test.png", include_bytes!("../../tests/gradient.png"));
        let mut wav = b"RIFF\x24\x77\x01\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\0\x77\x01\0".to_vec();
        for i in 0..48000u32 { wav.extend(((i * 7919) as i16).to_le_bytes()); }
        write("sound.wav", &wav);
        write("names", b"small\ntext\nkeys\n");
        for name in ["out0", "out1", "err0", "err1", "é.txt", "É.txt", "e.txt", "世界"] { write(name, b""); }
        write("records", records.as_bytes());
        write("keys", keys.as_bytes());
        write("numbers", numbers.as_bytes());
        write("base58", &b"theQwickBrnFxJmpsVr9\n".repeat(8192));
        write("pairs", pairs.as_bytes());
        write("duplicates", b"1234\n1234\n1234\nxyz\n".repeat(65536).as_slice());
        write("utf8", "café\t世界 🏃\n".repeat(131072).as_bytes());
        write("tabs", &b"\tword\t\tcontent\n".repeat(65536));
        write("spaces", &b"        word            content\n".repeat(65536));
        let fd = create("big");
        for _ in 0..8 { sys::write_all(fd, &text.as_bytes()[..2<<20]).unwrap(); }
        close(fd);
        let mut other = text.into_bytes();
        for line in other.split_mut(|c| *c == b'\n').step_by(997) { if !line.is_empty() { line[0] = b'X'; } }
        write("other", &other);
        assert_eq!(unsafe { rt::call(88, c"small".as_ptr() as usize, c"link".as_ptr() as usize, 0, 0, 0, 0) }, 0);
        cli::exit(0);
    }
    assert_eq!(bare::proc::wait(pid), (pid, 0));
}
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (open(a, 0), open(b, 0));
    let (mut x, mut y) = ([0; 8192], [0; 8192]);
    let ok = loop {
        let n = unsafe { sys::read(a, x.as_mut_ptr(), x.len()) };
        if n < 0 || n != unsafe { sys::read(b, y.as_mut_ptr(), y.len()) } || x[..n as usize] != y[..n as usize] { break false; }
        if n == 0 { break true; }
    };
    close(a);
    close(b);
    ok
}
fn absolute(dir: &str) -> String {
    let mut b = [0; 4097];
    assert!(!unsafe { sys::realpath(sys::cstr(dir.as_bytes()).as_ptr(), b.as_mut_ptr()) }.is_null(), "{dir}");
    String::from_utf8(unsafe { sys::from_c(b.as_ptr()) }).unwrap()
}

unsafe fn run(exe: &[u8], words: &[&str], envp: &[*const u8], side: usize) -> (i32, [i64; 3]) {
    let tool = words[0];
    let changes = words.iter().any(|s| s.starts_with("work/") || s.starts_with("of=work/"));
    if changes {
        match tool {
            "chgrp" | "chmod" | "chown" | "mv" | "rm" | "sync" | "unlink" => write("work/f", b"data"),
            "rmdir" => mkdir("work/dir"),
            _ => (),
        }
    }
    let input = match tool {
        "tty" | "stty" => open("/dev/ptmx", sys::O_RDWR | 0o400),
        _ => open(words.last().unwrap().strip_prefix('<').unwrap_or("/dev/null"), 0),
    };
    let out = ["out0", "out1", "decoded"][side];
    let mut pipe = [-1; 2];
    let output = if tool == "yes" {
        assert_eq!(sys::pipe2(pipe.as_mut_ptr(), sys::O_CLOEXEC), 0);
        pipe[1]
    } else { create(out) };
    let error = create(["err0", "err1", "decode.err"][side]);
    let args: Vec<_> = words.iter().take_while(|w| !w.starts_with('<')).map(|w| sys::cstr(w.as_bytes())).collect();
    let argv: Vec<_> = args.iter().map(|s| s.as_ptr()).chain([ptr::null()]).collect();
    let start = measure::now();
    let pid = sys::fork();
    assert!(pid >= 0);
    if pid == 0 {
        for (i, fd) in [input, output, error].into_iter().enumerate() {
            if sys::dup2(fd, i as i32) < 0 { sys::_exit(126); }
        }
        sys::execve(exe.as_ptr(), argv.as_ptr(), envp.as_ptr());
        sys::_exit(127);
    }
    close(input);
    close(output);
    close(error);
    if pipe[0] >= 0 {
        let mut left = 8 << 20;
        let mut buf = [0; 32768];
        while left > 0 {
            let n = sys::read(pipe[0], buf.as_mut_ptr(), buf.len());
            if n <= 0 { break; }
            left -= n;
        }
        close(pipe[0]);
        assert!(left <= 0);
    }
    let result = measure::finish(pid, start);
    if changes { cleanup("work"); }
    result
}
fn stats(samples: &[[i64; 3]]) -> String {
    let collect = |i: usize| {
        let mut v: Vec<i64> = samples.iter().map(|s| s[i]).collect();
        v.sort_unstable();
        (v[0], v[v.len() / 2])
    };
    let ((w, wm), (c, cm), (_, mem)) = (collect(0), collect(1), collect(2));
    format!("{w}\t{wm}\t{c}\t{cm}\t{mem}")
}
unsafe fn main(argc: i32, argv: *const *const u8, _: *const *const u8) -> i32 {
    let args = cli::args(argc, argv);
    let n: usize = env(b"N").unwrap_or("15").parse().unwrap();
    assert!(n > 0);
    cli::set_name(b"bench");
    let mut failed = false;
    let ours = absolute(env(b"OURS").unwrap_or("bin"));
    let reference = absolute(env(b"ORIG").unwrap_or(&format!("{}/.local/share/bare/gnu/usr/bin", env(b"HOME").unwrap())));
    let baseline = env(b"BASELINE").map(absolute);
    let mut nonce = [0u8; 8];
    assert_eq!(sys::getrandom(nonce.as_mut_ptr(), 8, 0), 8);
    let dir = format!("{}/bench-{:x}", env(b"XDG_RUNTIME_DIR").unwrap_or("/tmp"), u64::from_ne_bytes(nonce));
    let home = sys::cstr(format!("HOME={dir}").as_bytes());
    let config = sys::cstr(format!("XDG_CONFIG_HOME={dir}").as_bytes());
    let envp = [c"PATH=/usr/bin:/bin".as_ptr().cast(), c"LC_ALL=en_US.UTF-8".as_ptr().cast(),
        c"TZ=America/Chicago".as_ptr().cast(), c"BARE_ONLY=1".as_ptr().cast(), c"TERM=xterm-256color".as_ptr().cast(), home.as_ptr(), config.as_ptr(), ptr::null()];
    let roots = [&ours, baseline.as_ref().unwrap_or(&reference)];
    let helper_paths = [roots[0], roots[1], &reference]
        .map(|root| sys::cstr(format!("PATH={root}:/usr/bin:/bin").as_bytes()));
    let helper_env = helper_paths.each_ref().map(|path| {
        let mut e = envp;
        e[0] = path.as_ptr();
        e
    });
    let original_env = &helper_env[2];
    mkdir(&dir);
    let path = sys::cstr(dir.as_bytes());
    assert_eq!(sys::chdir(path.as_ptr()), 0);
    sys::set_signal(sys::SIGPIPE, 0);
    assert_eq!(sys::setrlimit(1, &[128 << 20; 2]), 0);
    assert_eq!(sys::setrlimit(4, &[0; 2]), 0);
    fixtures();
    mkdir("work");
    cli::write(b"command\tbare_ns\tbare_median_ns\tbare_cpu_us\tbare_median_cpu_us\tbare_KiB\tref_ns\tref_median_ns\tref_cpu_us\tref_median_cpu_us\tref_KiB\n");
    let mut total = 0;
    let mut rpm_ready = false;
    let mut tar_ready = false;
    let mut cpio_ready = false;
    let mut sqlite_ready = false;
    let mut zstd_ready = false;
    let mut xz_ready = false;
    let mut bzip_ready = false;
    let zstd = sys::cstr(format!("{reference}/zstd").as_bytes());
    for case in include_str!("commands.txt").lines() {
        let expanded = case.replace("UID", &sys::getuid().to_string()).replace("GID", &sys::getgid().to_string())
            .replace("ORIG/", &format!("{reference}/")).replace("WORKDIR", &dir);
        let words: Vec<_> = if case.starts_with("sqlite3 ") { expanded.splitn(3, ' ').collect() }
            else { expanded.split_ascii_whitespace().collect() };
        let tool = words[0];
        if argc > 1 && !args[1..].contains(&tool.as_bytes()) { continue; }
        let paths = roots.map(|root| sys::cstr(format!("{root}/{tool}").as_bytes()));
        if paths.iter().any(|p| sys::access(p.as_ptr(), 1) != 0) {
            cli::say(&[b"missing ", tool.as_bytes()]);
            failed = true;
            continue;
        }
        if !rpm_ready && matches!(tool, "rpm2cpio" | "rpm2archive") {
            let cache = format!("{reference}/../../core");
            let files = bare::fs::entries(cache.as_bytes(), true).unwrap();
            let name = sys::entries(&files).map(|(_, _, n)| &n[..n.len()-1])
                .filter(|n| n.starts_with(b"coreutils-") && n.ends_with(b".rpm")).max().unwrap();
            let rpm = sys::cstr(&[cache.as_bytes(), b"/", name].concat());
            assert_eq!(rt::call(88, rpm.as_ptr() as usize, c"core.rpm".as_ptr() as usize, 0, 0, 0, 0), 0);
            rpm_ready = true;
        }
        let fixture = || sys::cstr(format!("{reference}/{tool}").as_bytes());
        if tool == "tar" && !tar_ready {
            for (flags, name) in [("-cf", "text.tar"), ("-czf", "text.tgz")] {
                assert_eq!(run(&fixture(), &["tar", flags, name, "text"], original_env, 1).0, 0);
            }
            assert_eq!(run(&zstd, &["zstd", "-q", "-T1", "text.tar", "-o", "text.tzst"], original_env, 1).0, 0);
            tar_ready = true;
        }
        if !zstd_ready && matches!(tool, "zstd" | "zstdcat" | "zstdmt" | "unzstd") {
            assert_eq!(run(&zstd, &["zstd", "-q", "-T1", "text"], original_env, 1).0, 0);
            zstd_ready = true;
        }
        if !xz_ready && matches!(tool, "xz" | "xzcat" | "unxz") {
            let xz = sys::cstr(format!("{reference}/xz").as_bytes());
            assert_eq!(run(&xz, &["xz", "-kT1", "text"], original_env, 1).0, 0);
            xz_ready = true;
        }
        if !bzip_ready && matches!(tool, "bzip2" | "bzcat" | "bunzip2") {
            let bzip = sys::cstr(format!("{reference}/bzip2").as_bytes());
            assert_eq!(run(&bzip, &["bzip2", "-k", "text"], original_env, 1).0, 0);
            bzip_ready = true;
        }
        if tool == "cpio" && !cpio_ready {
            assert_eq!(run(&fixture(), &["cpio", "-oHcrc", "-O", "text.cpio", "<names"], original_env, 1).0, 0);
            cpio_ready = true;
        }
        if tool == "sqlite3" && !sqlite_ready {
            let query = "CREATE TABLE events(id INTEGER PRIMARY KEY, path TEXT, level INTEGER);
                WITH RECURSIVE row(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM row WHERE i<8192)
                INSERT INTO events SELECT i, 'src/file-' || i, i%10 FROM row;
                CREATE INDEX paths ON events(path COLLATE NOCASE);";
            assert_eq!(run(&fixture(), &["sqlite3", "test.db", query], original_env, 1).0, 0);
            sqlite_ready = true;
        }
        // Keep helpers such as diff3's two diff processes on the same side.
        let helpers = matches!(tool, "diff3" | "sdiff" | "gunzip" | "zcat" | "tar" | "egrep" | "fgrep");
        let test = |side: usize| run(&paths[side], &words, if helpers { &helper_env[side] } else { &envp }, side);
        let status = [test(0).0, test(1).0];
        let varying = matches!(tool, "shuf" | "yes" | "mktemp" | "uptime" | "w" | "ps" | "pgrep" | "free" | "df" | "pinky" | "vmstat" | "top" | "pstree" | "pidof" | "ss");
        // Compressed frames can differ. Decode each with the other implementation before timing.
        let matches_output = || match words.as_slice() {
            ["zstd", "-qc", input] => ["out0", "out1"].iter().enumerate().all(|(i, encoded)| {
                run(&paths[1-i], &[tool, "-dc", encoded], &envp, 2).0 == 0 && same("decoded", input)
            }),
            _ => varying || same("out0", "out1"),
        };
        if status[0] != status[1] || status[0] > 1 && !(tool == "yes" && status[0] == 141) ||
            !matches_output() || !same("err0", "err1") {
            cli::say(&[format!("mismatch {case} {status:?} ").as_bytes(), &sys::read_file(b"err0").unwrap()]);
            failed = true;
            continue;
        }
        let mut samples = [Vec::with_capacity(n), Vec::with_capacity(n)];
        for i in 0..n {
            for side in [i & 1, 1 - (i & 1)] {
                let (st, sample) = test(side);
                assert_eq!(st, status[side], "{case}");
                samples[side].push(sample);
            }
        }
        cli::write(format!("{case}\t{}\t{}\n", stats(&samples[0]), stats(&samples[1])).as_bytes());
        total += 1;
    }
    cleanup(".");
    assert_eq!(sys::chdir(c"/".as_ptr().cast()), 0);
    assert_eq!(rt::call(84, path.as_ptr() as usize, 0, 0, 0, 0, 0), 0);
    (failed || total == 0) as i32
}
