# cat, head, tail and ls

GNU coreutils 9.11's options, output and messages, on `lib` alone. `cat`, `head` and `tail` let the kernel copy where it can; `ls` asks about files on every core once there are many.

`python3 tests/compare.py cat head tail ls` runs the cases. The only differences are the wording of `--help` and `--version`.
