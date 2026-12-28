# diff, cmp, diff3 and sdiff

GNU diffutils 3.12 comparisons on [lib](../lib). `cmp`, binary files and plain `diff -q` compare blocks. Text comparisons skip equal prefixes and suffixes and search for matching lines from both ends. `diff3` combines two such searches in memory.

Use `cmp -s` for a status check. Like GNU 3.12, `cmp -l` can exit zero after printing differences in earlier blocks.

`diff -l`, interactive `sdiff -o` and an explicit `--diff-program` use the original program. Help and version text are our own. Very large, heavily rearranged files can give different valid edits.

`python3 diff/test.py` compares the four tools with GNU. Set `OURS` and `ORIG` to use other binary directories.
