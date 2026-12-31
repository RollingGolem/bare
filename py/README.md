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

On a Ryzen 9 9950X3D, 27 native scripts ran on one CPU, alternating with CPython. Each had 13 runs, or 79 for the empty script, file edit and short JSON report. With handoffs disabled, bare beat CPython 3.15.3 on all 27 scripts. The median speedup was 3.84× using median elapsed times and 3.86× using best times.

Selected median CPU times in milliseconds and median peak RSS in MiB.

| Script | bare ms | CPython ms | bare MiB | CPython MiB |
|---|---:|---:|---:|---:|
| Empty script | 0.123 | 5.45 | 1.5 | 9.6 |
| Edit a 70 kB file | 0.295 | 7.03 | 2.0 | 10.8 |
| Count 4.8 million words | 167.04 | 383.76 | 32.5 | 316.8 |
| JSON log and regex | 243.30 | 295.86 | 3.0 | 13.2 |
| Read and split lines | 210.76 | 261.39 | 2.0 | 11.1 |
| Floating-point loop | 19.74 | 146.52 | 1.8 | 10.8 |
| Collatz loop | 22.44 | 1267.41 | 1.8 | 10.2 |
| Sieve | 7.04 | 315.50 | 6.5 | 48.6 |
| Recursion | 13.78 | 94.26 | 2.0 | 10.3 |
| Matrix | 12.26 | 84.61 | 3.0 | 14.3 |
| Flood fill | 41.75 | 271.81 | 82.5 | 125.6 |
| Small objects | 29.75 | 117.66 | 1.8 | 10.8 |
| Closures | 28.46 | 100.78 | 2.0 | 10.6 |
| Generators | 47.92 | 81.75 | 2.0 | 10.3 |
| Sort by key | 81.81 | 294.83 | 72.3 | 144.8 |
| Powers and logarithms | 21.99 | 84.74 | 1.8 | 10.9 |
| Large integers | 22.34 | 31.60 | 2.3 | 11.1 |
| Caught exceptions | 74.79 | 113.31 | 2.0 | 10.9 |
| Longest common subsequence | 16.82 | 33.71 | 2.0 | 10.6 |
| Group by integer key | 16.63 | 86.58 | 12.5 | 32.4 |

## Compatibility

With handoff enabled, 10,434 of 10,440 recorded scripts matched CPython on stdout, stderr, status and file contents in isolated runs. Six stdout differences involved time, randomness or the interpreter path. Of 2,400 generated programs, 2,393 matched natively and seven handed off.

## Limits

- `import` of most modules, `sin` and the like, special methods, `async` and `match` belong to the original.
- Reference cycles stay allocated until exit.
- Iteration that exposes the order of a numeric set goes to CPython.
