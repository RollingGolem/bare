#![no_std]
#![forbid(unsafe_code)]
#![no_main]
use files::rsync::main as run;
include!("../single.rs");
