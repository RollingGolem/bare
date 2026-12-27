# lib

What our tools are built on: everything a C library and the usual packages would provide. x86-64 Linux, `no_std` Rust with `alloc`.

| File | Role |
|---|---|
| `rt.rs` | Program entry, system calls, memory and byte-search primitives |
| `heap.rs` | Allocator without headers or locks; every thread has its own heap |
| `thread.rs` | Threads, futexes, a small lock |
| `sys.rs` | The system interface, named after the C functions it stands in for |
| `regex.rs`, `perl.rs` | glibc's, GNU grep's and Perl's regular expressions |
| `scan.rs` | Finds the lines of a text that a regular expression matches |
| `locale.rs`, `tables.rs`, `locale.bin` | Character classes, case and sort order of glibc's C and UTF-8 locales |
| `pattern.rs` | Shell patterns and pathname expansion |
| `num.rs`, `time.rs`, `net.rs` | Number formatting and parsing; time zones and dates; accounts, host names and connections |

A program is `bare::program!(main, threads);` and `unsafe fn main(argc, argv, envp) -> i32`. One that does nothing is 616 bytes.

`tests/fuzz.py [KINDS] [N] [SEED]` compares the pieces with the system's glibc on random input. `tools/gen_tables.py` regenerates the tables from glibc's answers.
