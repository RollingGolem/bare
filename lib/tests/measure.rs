use bare::proc;
pub use proc::monotonic_ns as now;

pub fn finish(pid: i32, start: i64) -> (i32, [i64; 3]) {
    let Ok((status, u)) = proc::measured(pid) else { return (126, [0; 3]); };
    (proc::exit_status(status), [now() - start, u.user_us() + u.system_us(), u.peak])
}
