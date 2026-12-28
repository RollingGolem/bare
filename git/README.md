# git

Git 2.98's reading commands, on `lib` and `zip` alone: `status`, `diff`, `log`, `show`, `rev-parse`, `ls-files`, `ls-tree`, `cat-file`, `merge-base`, `rev-list --count`, `branch --show-current` and `remote -v`.

**Everything else goes to the original**, with the same arguments: commands that write, and any option, setting, attribute or kind of repository that ours doesn't know for certain (submodules in `status` and `diff`, conflicts, shallow clones, output to a terminal, errors). That costs about 0.4 ms. The original is looked for in `$BARE_GIT`, `/usr/libexec/bare/git` and `/usr/bin/git`. With `BARE_GIT_ONLY=1`, ours exits with 125 instead, which shows what it answers itself.

`compare.py` checks output, errors and exit status. Use `history REPO` on a repository's commits, `calls FILE` on logged calls or `random` on made-up repositories.

## History

Counts and deep first-parent lookups can follow a checksummed commit-graph, including split chains. Ranges keep Git's date-ordered walk when clocks overlap. Long walks unpack nearby commits on up to four CPUs. The parents and dates still determine the output order.

On 80,000 generated commits in one pack, `rev-list --count HEAD` took 3.9 ms with a graph and 56 ms without one. Git 2.98 took 11 and 200 ms. `log --oneline` took 61–62 ms against Git's 245–251 ms. These are medians of 18 alternating pairs on a Ryzen 7 7800X3D.

## Limits

- Large packs and indexes are mapped read-only. Git replaces them by rename. Truncating a mapped file in place can cause `SIGBUS`.
- Damaged chunk directories and malformed index tree caches go to the original. Multi-pack indexes supply object counts for abbreviations. Object reads use the individual pack indexes, so damage confined to multi-pack offsets can go unnoticed.
- Plain `log --oneline` buffers its output until the walk succeeds so a late error can still go to the original.
- `status` never writes a refreshed index. After many files were touched but not changed, it hands over, and the original does.
- A diff of hundreds of files takes more memory than the original's, because it works on every core: 18 MB against 12 for 20 commits of a large project.
