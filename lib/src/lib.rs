//! What our tools are built on: everything a C library would provide, and nothing from outside. x86-64 Linux.
#![no_std]
#![deny(unsafe_code)]
#![allow(clippy::missing_safety_doc, suspicious_runtime_symbol_definitions)]
#[macro_use]
extern crate alloc;
pub mod cli;
pub mod crc;
pub mod crew;
pub mod date;
pub mod decimal;
#[expect(unsafe_code, reason = "Linux filesystem calls borrow file names and buffers for the duration of the syscall")]
pub mod fs;
#[expect(unsafe_code, reason = "GlobalAlloc owns raw pages and freelists outside the Rust allocator")]
pub mod heap;
pub mod ids;
pub mod locale;
pub mod math;
pub mod net;
pub mod num;
pub mod path;
pub mod pattern;
mod perl;
pub mod proc;
pub mod quote;
pub mod regex;
#[expect(unsafe_code, reason = "ELF entry, system call ABI, CPU detection and compiler memory intrinsics")]
pub mod rt;
pub mod scan;
pub mod sha;
pub mod simd;
#[expect(unsafe_code, reason = "Linux ABI boundary for calls without libc")]
pub mod sys;
mod tables;
pub mod term;
#[expect(unsafe_code, reason = "clone, futexes and synchronized access to thread storage")]
pub mod thread;
pub mod time;
pub mod unicode;

/// What std's prelude would provide.
pub mod prelude { pub use alloc::{borrow::ToOwned, boxed::Box, string::{String, ToString}, vec::Vec}; }

/// Declares a program: `program!(main)`, with `fn main(args: bare::rt::Args) -> i32`.
#[macro_export]
macro_rules! program {
    ($main:path) => {
        #[global_allocator]
        static ALLOC: $crate::heap::Alloc = $crate::heap::Alloc;
        #[no_mangle]
        fn bare_main(args: $crate::rt::Args) -> i32 { $main(args) }
        #[panic_handler]
        fn panic(i: &core::panic::PanicInfo) -> ! { $crate::panicked(env!("CARGO_PKG_NAME"), i) }
    };
}
/// What to do instead of giving up, once.
pub static RESCUE: thread::Lock<Option<fn() -> !>> = thread::Lock::new(None);
#[cold]
pub fn panicked(name: &str, i: &core::panic::PanicInfo) -> ! {
    if let Some(f) = RESCUE.with(|r| r.take()) { f() }
    #[cfg(debug_assertions)]
    let _ = sys::write_all(2, format!("{}: internal error at {}:{}\n", name, i.location().map_or("?", |l| l.file()), i.location().map_or(0, |l| l.line())).as_bytes());
    #[cfg(not(debug_assertions))]
    {
        let _ = i;
        let _ = sys::write_all(2, name.as_bytes());
        let _ = sys::write_all(2, b": internal error\n");
    }
    sys::_exit(134)
}
// The prebuilt libraries reference the unwinder, but panics abort here.
macro_rules! no_unwind { ($($n:ident)*) => { $(#[expect(unsafe_code, reason = "the compiler links the unmangled ABI symbol")] #[no_mangle] pub extern "C" fn $n() -> usize { 0 })* } }
no_unwind! { rust_eh_personality _Unwind_Resume }
