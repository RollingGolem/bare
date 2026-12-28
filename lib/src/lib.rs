//! What our tools are built on: everything a C library would provide, and nothing from outside. x86-64 Linux.
#![no_std]
#![allow(clippy::missing_safety_doc, suspicious_runtime_symbol_definitions)]
#[macro_use]
extern crate alloc;
pub mod cli;
pub mod crc;
pub mod crew;
pub mod date;
pub mod decimal;
pub mod fs;
pub mod heap;
pub mod ids;
pub mod locale;
pub mod net;
pub mod num;
pub mod path;
pub mod pattern;
mod perl;
pub mod proc;
pub mod quote;
pub mod regex;
pub mod rt;
pub mod scan;
pub mod sha;
pub mod simd;
pub mod sys;
mod tables;
pub mod term;
pub mod thread;
pub mod time;
pub mod unicode;

/// What std's prelude would provide.
pub mod prelude { pub use alloc::{borrow::ToOwned, boxed::Box, string::{String, ToString}, vec::Vec}; }

/// Declares a program: `program!(main, threads)`, with `unsafe fn main(argc, argv, envp) -> i32` and whether it starts threads.
#[macro_export]
macro_rules! program {
    ($main:path, $threads:literal) => {
        #[global_allocator]
        static ALLOC: $crate::heap::Alloc<$threads> = $crate::heap::Alloc;
        #[no_mangle]
        unsafe fn bare_main(argc: i32, argv: *const *const u8, envp: *const *const u8) -> i32 { $main(argc, argv, envp) }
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
macro_rules! no_unwind { ($($n:ident)*) => { $(#[no_mangle] pub extern "C" fn $n() -> usize { 0 })* } }
no_unwind! { rust_eh_personality _Unwind_Resume }
