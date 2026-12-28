# lib

What our tools are built on: everything a C library and the usual packages would provide. x86-64 Linux, `no_std` Rust with `alloc`.

| File | Role |
|---|---|
| `rt.rs` | Program entry, system calls, memory and byte-search primitives |
| `heap.rs` | Allocator without headers or locks; every thread has its own heap |
| `thread.rs`, `crew.rs` | Threads, futexes, a small lock; work shared by threads whose output stays in order |
| `cli.rs`, `quote.rs` | Options as getopt_long reads them, messages, output; names quoted as GNU's tools do |
| `proc.rs` | Starts programs; command lines filled with as many arguments as fit |
| `sys.rs` | The system interface, named after the C functions it stands in for |
| `regex.rs`, `perl.rs` | glibc's, GNU grep's, Perl's and Rust's regular expressions |
| `scan.rs` | Finds the lines of a text that a regular expression matches |
| `locale.rs`, `tables.rs`, `locale.bin` | Character classes, case and sort order of glibc's C and UTF-8 locales |
| `unicode.rs`, `unicode.bin` | Unicode's properties, for `\p{...}` |
| `pattern.rs` | Shell patterns and pathname expansion |
| `num.rs`, `time.rs`, `date.rs` | Number formatting and parsing; time zones and dates; dates as GNU's `date -d` reads them |
| `net.rs`, `ids.rs` | Accounts, host names and connections; names of users and groups |

A program is `bare::program!(main, threads);` and `unsafe fn main(argc, argv, envp) -> i32`. One that does nothing is 616 bytes.

`tests/fuzz.py [KINDS] [N] [SEED]` compares the library with glibc on random input and dates with `date`. To regenerate the locale tables from glibc, run `rustc --edition=2021 -O tools/gen_tables.rs -o ../target/gen_tables && ../target/gen_tables` from this directory. `tools/gen_unicode.py` generates Unicode properties from regex-syntax.

`tests/floor.py` shows how close the search loops come to the processor's limits, computed by [santa](https://github.com/chadbrewbaker/santa) (needs uv). At a distance they take 32 or 64 bytes at a time, with AVX2 or AVX-512 where there is one.
