# sed

Fedora sed 4.10 compatibility on `lib` alone. Lines that no command waits for are passed over in bulk by the same search that `grep` uses. `--debug` traces each command to stdout, including during in-place edits.

`-i` stages output in the input directory and replaces the directory entry. `-c -i` copies the result into the existing inode, preserving hard links and following symlinks. Copying is not atomic. Use a backup suffix to retain the original data.

`--version` identifies bare. `--sandbox` also rejects restricted commands in earlier script fragments. Run `python3 tests/compare.py sed` for the comparisons.
