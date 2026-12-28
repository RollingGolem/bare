#![no_std]
#![forbid(unsafe_code)]
#![no_main]
use files::journal::main as run;
include!("../single.rs");
