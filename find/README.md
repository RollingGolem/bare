# find and xargs

GNU findutils 4.11's options, output and messages, on `lib` alone. An expression that only looks at files goes through the folders on every core, and the output still comes in GNU's order; one that changes things (`-exec ... ;`, `-delete`, `-ls`) takes one file at a time.

`python3 tests/compare.py find xargs` runs the cases, `random find` and `random xargs` random calls, and `python3 tests/bench.py [TREE] find` the times.

What differs from GNU's, on purpose:

- `-fstype` and `%F` know btrfs, where GNU's says `unknown`; `%B` shows the time of birth, where GNU's shows -1.
- `%h` of a one-letter argument with a slash, `x/`, is `.` as for every other name.
- A pattern never matches half a character: `[!a-z]*` leaves out `é`, which is between `a` and `z`.
- Tests are never moved across an action, so `-print -regex X` prints everything.
- `-ok` commands get an empty input instead of none.
- `xargs -I` with a 0 byte in the input loses what follows the byte, not the rest of the argument too.
