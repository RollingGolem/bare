# python3

Python 3.15 for scripts, on `lib` alone, with its own JIT. What it knows it runs itself; everything else runs in the original (`/usr/libexec/bare/python3`, a link to `python3.15`), which stays installed.

The VM stages batch input, stdout and file writes until it finishes. A handoff discards pending bytes and execs CPython with the original stdin. Once the first effect is committed, even an I/O failure or panic cannot restart the script. Writes to multiple files can still fail partway through.

Live streams, sleeps, explicit flushes, privileged execution and unsupported operations go to CPython. Limits are 64 MiB of stdin or pending files and 128 KiB of stdout.

| File | Role |
|---|---|
| `parse.rs`, `code.rs` | Text to tree, tree to code for a machine with registers. `enumerate`, `zip`, `range` and a few written-out pairs need no objects in loops |
| `vm.rs`, `iter.rs`, `builtin.rs` | Runs the code, and notes which kinds of values come by |
| `jit.rs`, `asm.rs` | Machine code for loops after 60 rounds and functions after 40 calls, for the kinds seen so far. If another kind comes by, the interpreter goes on from that instruction |
| `val.rs`, `big.rs`, `math.rs` | Values of 16 bytes, with text up to 14 bytes inside. Lists of only ints, floats or bools keep them without tags. Whole numbers of any size, and powers and logarithms rounded as glibc does |
| `err.rs`, `tell.py` | Exceptions. Of one that nobody catches, the original's own `traceback` writes the report, from what we know of it |
| `out.rs` | Staged output and the point where handoff becomes impossible |
| `text.rs`, `json.rs`, `re.rs`, `files.rs` | What scripts use most |

With `BARE_PY_ONLY=1` it says why it would leave a script to the original, and exits with 125.

After building, `cargo test --offline -p py --test handoff` checks that a handoff leaves files and input untouched. `compare.py FILE` runs a JSON list of scripts with both, in a sandbox. `fuzz.py [N] [SEED]` makes programs whose variables change kind in hot loops, with exceptions.

## Times

Processor time in ms and peak memory, against Python 3.15.3 with and without its own JIT, and PyPy 8.

| | bare | Python | its JIT | PyPy |
|---|---|---|---|---|
| Nothing | **0.2**, 1 MB | 6.3, 10 MB | 6.5, 10 MB | 11, 56 MB |
| Edit a file | **0.4**, 1 MB | 8.3, 11 MB | 8.6, 11 MB | 21, 63 MB |
| Count 4.8 million words | **258**, 32 MB | 528, 316 MB | 472, 317 MB | 632, 416 MB |
| JSON log and regex | 242, 2 MB | 369, 12 MB | 371, 13 MB | **232**, 74 MB |
| Lines of a file | 278, 1 MB | 386, 10 MB | 319, 11 MB | **184**, 62 MB |
| Fractions in a loop | **26**, 1 MB | 445, 10 MB | 196, 11 MB | 34, 60 MB |
| Whole numbers (Collatz) | **31**, 1 MB | 2,118, 10 MB | 1,613, 11 MB | 47, 60 MB |
| Sieve | **11**, 5 MB | 440, 48 MB | 388, 49 MB | 43, 98 MB |
| Recursion | **21**, 1 MB | 162, 10 MB | 121, 11 MB | 26, 61 MB |
| Matrix | **18**, 2 MB | 220, 14 MB | 114, 15 MB | 24, 62 MB |
| Flood fill | **57**, 81 MB | 500, 125 MB | 318, 125 MB | 115, 144 MB |
| Small objects | 42, 1 MB | 201, 10 MB | 153, 11 MB | **13**, 60 MB |
| Closures | 55, 1 MB | 148, 10 MB | 136, 11 MB | **15**, 61 MB |
| Generators | 57, 1 MB | 132, 10 MB | 118, 11 MB | **54**, 61 MB |
| Sort by key | **172**, 73 MB | 344, 144 MB | 333, 144 MB | 557, 177 MB |

Against Python alone: powers and logarithms 29 ms to its 145, whole numbers of up to 14,000 bits 38 to 66, and 350,000 exceptions about level.

Leaving out every check of a value's kind, size or place changes times by 0 to 20%, so type hints would have nothing to give.

## The same results

The comparison covers stdout, stderr, status and file contents for 10,440 agent scripts. Time, random numbers, live inputs and interpreter paths can differ. About 430 mistakes are reported word for word, 3,400 random patterns of `re` match alike, and of 13,000 broken scripts it accepted none.

## What differs

- Batch writes become visible at exit. Killing the process earlier discards staged output.
- `import` of most modules, `sin` and the like, special methods, `async` and `match` belong to the original.
- Objects that refer to each other in a circle are never freed.
- Where iterating over a set of numbers shows its order, the original starts over.
