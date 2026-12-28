// wait4 measures the entire child, including exec and any workers.
use bare::{rt, sys};

pub fn now() -> i64 { let t = sys::now(1); t.sec * 1_000_000_000 + t.nsec }

pub fn finish(pid: i32, start: i64) -> (i32, [i64; 3]) {
    let (mut st, mut ru) = (0i32, [0i64; 18]);
    loop {
        let r = unsafe { rt::call(61, pid as usize, &mut st as *mut _ as usize, 0, ru.as_mut_ptr() as usize, 0, 0) };
        if r == pid as isize { break; }
        if r != -4 { return (126, [0; 3]); }
    }
    let elapsed = now() - start;
    let cpu = (ru[0] + ru[2]) * 1_000_000 + ru[1] + ru[3];
    let status = if st & 127 != 0 { 128 + (st & 127) } else { st >> 8 & 255 };
    (status, [elapsed, cpu, ru[4]])
}
