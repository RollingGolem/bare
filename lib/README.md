# lib

The shared runtime for x86-64 Linux, in `no_std` Rust with `alloc`.

| File | Role |
|---|---|
| `rt.rs`, `simd.rs` | Static PIE entry, memory primitives, checked vector transfers and byte searches |
| `heap.rs` | Per-thread allocator and shared free lists |
| `thread.rs`, `crew.rs` | Threads, futexes, locks and ordered parallel work |
| `cli.rs`, `quote.rs` | Options, diagnostics, GNU quoting and handoff to an original executable |
| `proc.rs` | Child processes, argument limits, exit status and resource usage |
| `fs.rs`, `path.rs` | Owned descriptors, pinned directories, paths and input snapshots |
| `sys.rs` | The system interface, named after the C functions it stands in for |
| `regex.rs`, `perl.rs` | glibc's, GNU grep's, Perl's and Rust's regular expressions |
| `scan.rs` | Finds the lines of a text that a regular expression matches |
| `locale.rs`, `tables.rs`, `locale.bin` | Character classes, case and sort order of glibc's C and UTF-8 locales |
| `unicode.rs`, `unicode.bin` | Unicode's properties, for `\p{...}` |
| `pattern.rs` | Shell patterns and pathname expansion |
| `num.rs`, `decimal.rs`, `math.rs` | Numeric parsing, formatting, decimal arithmetic, powers and logarithms |
| `time.rs`, `date.rs` | Time zones and dates, including GNU `date -d` syntax |
| `net.rs`, `ids.rs` | Host names, connections, users and groups |
| `term.rs` | Compiled terminfo entries |
| `crc.rs`, `sha.rs` | Integrity checks shared by checksums, archive readers and Git |

Long reads clean up after themselves (`fs::passed`). When memory is full, Linux may drop warm files to keep what one long read has passed through, so from 128 MB on a read keeps only its last 64 MB cached. A file that was cached before stays.

Declare `bare::program!(main);` and `fn main(args: bare::rt::Args) -> i32`. `args.iter()` borrows the original argument bytes.

`tests/fuzz.py [KINDS] [N] [SEED]` compares the library with glibc on random input and dates with `date`. To regenerate the locale tables from glibc, run `rustc --edition=2021 -O tools/gen_tables.rs -o ../target/gen_tables && ../target/gen_tables` from this directory. `tools/gen_unicode.py` generates Unicode properties from regex-syntax.

`tests/floor.py` shows how close the search loops come to the processor's limits, computed by [santa](https://github.com/chadbrewbaker/santa) (needs uv). At a distance they take 32 or 64 bytes at a time, with AVX2 or AVX-512 where there is one.
