# py

Python 3.15 for scripts, on `lib` alone, with its own JIT. Not finished: it isn't part of `bare` yet.

Output and files wait until the script ends. When something comes up that it doesn't know, or that fails, it drops them and the original (`/usr/libexec/bare/python3` or `/usr/bin/python3`) runs the script from the start. So exceptions are never its own business, and `try` just runs its body. With `BARE_PY_ONLY=1` it says why and exits with 125 instead.

| File | Role |
|---|---|
| `parse.rs`, `code.rs` | Text to tree, tree to code for a machine with registers. `enumerate`, `zip`, `range` and a few written-out pairs need no objects in loops |
| `vm.rs`, `iter.rs`, `builtin.rs` | Runs the code, and notes which kinds of values come by |
| `jit.rs`, `asm.rs` | Machine code for loops after 60 rounds and functions after 40 calls, for the kinds seen so far. If another kind comes by, the interpreter goes on from that instruction |
| `val.rs` | Values of 16 bytes, with text up to 14 bytes inside. Lists of only ints, floats or bools keep them without tags |
| `text.rs`, `json.rs`, `re.rs`, `files.rs` | What scripts use most |

`compare.py FILE` runs a JSON list of scripts with both, in a sandbox. `fuzz.py [N] [SEED]` makes programs whose variables change kind in hot loops.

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
| Closures | 50, 1 MB | 148, 10 MB | 136, 11 MB | **15**, 61 MB |
| Generators | 57, 1 MB | 132, 10 MB | 118, 11 MB | **54**, 61 MB |
| Sort by key | **172**, 73 MB | 344, 144 MB | 333, 144 MB | 557, 177 MB |

Leaving out every check of a value's kind, size or place changes times by 0 to 20%, so type hints would have nothing to give.

## What's missing

- Whole numbers beyond 64 bits, `sin`, `pow` and the like, most modules, special methods, and going on after an exception: the original starts over, however long the script has run.
- Output of a long script shows only at the end.
- Objects that refer to each other in a circle are never freed.
