// A small parent keeps the child's peak RSS meaningful. --time also reports wall ns and CPU µs.
#![no_std]
#![no_main]
#[macro_use]
extern crate alloc;
use bare::sys;
mod measure;
bare::program!(main, false);
unsafe fn main(argc: i32, argv: *const *const u8, envp: *const *const u8) -> i32 {
    if argc < 2 { return 2; }
    let timed = sys::from_c(*argv.add(1)) == b"--time";
    if timed && argc < 3 { return 2; }
    let cmd = argv.add(1 + timed as usize);
    let start = measure::now();
    let pid = sys::fork();
    if pid < 0 { return 126; }
    if pid == 0 { sys::execve(*cmd, cmd, envp); sys::_exit(127); }
    let (status, [elapsed, cpu, peak]) = measure::finish(pid, start);
    let msg = if timed { format!("{elapsed} {cpu} {peak}\n") } else { format!("{peak}\n") };
    let _ = sys::write_all(2, msg.as_bytes());
    status
}
