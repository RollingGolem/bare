# python3

A Python 3.15 interpreter and JIT in Rust, built on [bare](../lib). Unsupported scripts run in CPython through `/usr/libexec/bare/python3`.

## Handoff

The VM reads batch input without advancing a regular file or draining a closed pipe. It stages stdout and regular-file writes in memory. On handoff it discards the buffers and starts CPython with the input intact. Live streams, explicit flushes, sleeps, subprocesses, sockets and privileged execution go to CPython. The limits are 64 MiB each for stdin and pending files, 1,024 destinations and 128 KiB for stdout.

At exit the VM disables handoff, consumes the input once, publishes the files and flushes stdout. A failure here can leave partial output across destinations. The script never restarts after this point. Reads can still update access times or trigger filesystem notifications. Killing the process before publication discards pending output.

## Implementation

| File | Role |
|---|---|
| `parse.rs`, `code.rs` | Parser and register bytecode compiler. Some `enumerate`, `zip` and `range` loops skip temporary objects |
| `vm.rs`, `iter.rs`, `builtin.rs` | Interpreter, iterators, builtins and type profiling |
| `jit.rs`, `asm.rs` | Compiles loops after 60 iterations and functions after 40 calls. On a type change, the interpreter resumes at the affected instruction |
| `val.rs`, `big.rs`, `math.rs` | 16-byte values, short strings, typed lists, arbitrary-precision integers and [shared math routines](../lib/src/math.rs) |
| `err.rs`, `tell.py` | Exception handling. An isolated CPython helper can format a traceback from data without running the script |
| `out.rs` | Staged output and the point where handoff becomes impossible |
| `text.rs`, `json.rs`, `re.rs`, `files.rs` | Text, JSON, regular expressions and file operations |

Set `BARE_PY_ONLY=1` to report the reason for handoff and exit with status 125.

After building, `cargo test --offline -p py --test handoff` checks file metadata, pipe and socket input, and a failed stdout flush after an append. `compare.py FILE` runs a JSON list of scripts with both, in a sandbox. `fuzz.py [N] [SEED]` makes programs whose variables change kind in hot loops, with exceptions.

## Times

On a Ryzen 7 7800X3D, 27 native scripts ran on one CPU with the order rotated across builds. Each had 13 runs per build, or 79 for the empty script, file edit and short JSON report. With handoffs disabled, bare beat CPython 3.15.3 on all 27 scripts. The median speedup was 4.58× using median elapsed times and 4.48× using best times.

Static PIE and full RELRO added 1.1% to median elapsed time. All changes together added 4.9% against the [prior build](../README.md#speed-and-memory). Individual changes ranged from 43% faster for sorting by key to 32% slower for longest common subsequence.

Selected median CPU times in milliseconds and median peak RSS in MiB.

| Script | bare ms | CPython ms | bare MiB | CPython MiB |
|---|---:|---:|---:|---:|
| Empty script | 0.116 | 5.97 | 1.6 | 10.3 |
| Edit a 70 kB file | 0.325 | 7.73 | 2.1 | 11.4 |
| Count 4.8 million words | 208.89 | 525.12 | 32.8 | 345.5 |
| JSON log and regex | 311.12 | 385.42 | 3.1 | 12.5 |
| Read and split lines | 264.58 | 334.56 | 2.1 | 10.7 |
| Floating-point loop | 25.76 | 459.87 | 2.0 | 10.6 |
| Collatz loop | 24.13 | 1981.33 | 1.9 | 10.4 |
| Sieve | 11.06 | 443.33 | 6.6 | 48.4 |
| Recursion | 20.09 | 175.00 | 2.0 | 10.3 |
| Matrix | 18.89 | 222.69 | 3.1 | 14.2 |
| Flood fill | 61.71 | 530.43 | 82.5 | 125.7 |
| Small objects | 44.95 | 210.36 | 2.0 | 10.4 |
| Closures | 41.89 | 150.63 | 2.1 | 10.4 |
| Generators | 68.45 | 143.60 | 2.0 | 10.3 |
| Sort by key | 114.24 | 364.57 | 72.4 | 144.3 |
| Powers and logarithms | 27.60 | 122.43 | 2.0 | 10.7 |
| Large integers | 28.30 | 43.32 | 2.3 | 10.8 |
| Caught exceptions | 102.01 | 133.55 | 2.1 | 10.4 |
| Longest common subsequence | 22.95 | 67.20 | 2.0 | 10.3 |
| Group by integer key | 23.45 | 119.20 | 12.6 | 32.2 |

## Compatibility

With handoff enabled, 10,434 of 10,440 recorded scripts matched CPython on stdout, stderr, status and file contents in isolated runs. Six stdout differences involved time, randomness or the interpreter path. Of 2,400 generated programs, 2,393 matched natively and seven handed off.

## Limits

- `import` of most modules, `sin` and the like, special methods, `async` and `match` belong to the original.
- Reference cycles stay allocated until exit.
- Iteration that exposes the order of a numeric set goes to CPython.
