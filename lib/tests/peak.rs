// A small parent keeps the child's peak RSS meaningful. --time also reports wall ns and CPU µs.
#![no_std]
#![no_main]
#[macro_use]
extern crate alloc;
use bare::sys;
mod measure;
bare::program!(main);
fn main(argv: bare::rt::Args) -> i32 {
    let mut args = argv.iter().skip(1).peekable();
    let timed = args.next_if(|&s| s == b"--time").is_some();
    let Some(&name) = args.peek() else { return 2 };
    let path = sys::cstr(name);
    let program = bare::proc::Exec::new(args, None);
    let start = measure::now();
    let pid = unsafe { sys::fork() };
    if pid < 0 { return 126; }
    if pid == 0 { program.run(&path); sys::_exit(127); }
    let (status, [elapsed, cpu, peak]) = measure::finish(pid, start);
    let msg = if timed { format!("{elapsed} {cpu} {peak}\n") } else { format!("{peak}\n") };
    let _ = sys::write_all(2, msg.as_bytes());
    status
}
