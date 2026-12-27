#![no_std]
#![no_main]
bare::program!(main, true);
unsafe fn main(_: i32, _: *const *const u8, _: *const *const u8) -> i32 { 0 }
