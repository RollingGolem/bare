// A small parent keeps the child's peak RSS meaningful. --time also reports wall ns and CPU µs.
#![no_std]
#![no_main]
#[macro_use]
extern crate alloc;
use bare::{rt, sys};
bare::program!(main, false);
fn now() -> i64 { let t = sys::now(1); t.sec * 1_000_000_000 + t.nsec }
unsafe fn main(argc: i32, argv: *const *const u8, envp: *const *const u8) -> i32 {
    if argc < 2 { return 2; }
    let timed = sys::from_c(*argv.add(1)) == b"--time";
    if timed && argc < 3 { return 2; }
    let cmd = argv.add(1 + timed as usize);
    let start = now();
    let pid = sys::fork();
    if pid < 0 { return 126; }
    if pid == 0 { sys::execve(*cmd, cmd, envp); sys::_exit(127); }
    let (mut st, mut ru) = (0i32, [0i64; 18]);
    loop {
        let r = rt::call(61, pid as usize, &mut st as *mut _ as usize, 0, ru.as_mut_ptr() as usize, 0, 0);
        if r == pid as isize { break; }
        if r != -4 { return 126; }
    }
    let elapsed = now() - start;
    let cpu = (ru[0] + ru[2]) * 1_000_000 + ru[1] + ru[3];
    let msg = if timed { format!("{elapsed} {cpu} {}\n", ru[4]) } else { format!("{}\n",ru[4]) };
    let _ = sys::write_all(2, msg.as_bytes());
    if st & 127 != 0 { 128 + (st & 127) } else { st >> 8 & 255 }
}
