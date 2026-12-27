// Runs a command and prints the most memory it used, in KB, on stderr. Its own footprint is too small to blur the result.
#![no_std]
#![no_main]
extern crate alloc;
use bare::{prelude::*, rt, sys};
bare::program!(main, false);
unsafe fn main(_: i32, argv: *const *const u8, envp: *const *const u8) -> i32 {
    let pid = sys::fork();
    if pid == 0 { sys::execve(*argv.add(1), argv.add(1), envp); sys::_exit(127); }
    let (mut st, mut ru) = (0i32, [0i64; 18]);
    rt::call(61, pid as usize, &mut st as *mut _ as usize, 0, ru.as_mut_ptr() as usize, 0, 0);
    let _ = sys::write_all(2, format(ru[4]).as_bytes());
    st >> 8 & 255
}
fn format(n: i64) -> String { let mut s = n.to_string(); s.push('\n'); s }
