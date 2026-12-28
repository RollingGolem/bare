# cat, du, head, tail and ls

GNU coreutils 9.11's options, output and messages, on `lib` alone. `cat`, `head` and `tail` let the kernel copy where it can; `ls` asks about files on every core once there are many. In `du` every folder is a task for some core, and one thread at a time adds the results up in GNU's order, which settles which of several hard links counts.

`python3 tests/compare.py cat du head tail ls` runs the cases. The only differences:

- The wording of `--help` and `--version`.
- `du` says why it can't follow a broken link, and stops at the first wrong option letter.
- `du -a` of hundreds of thousands of files takes up to 20 MB, where GNU's takes 8.
