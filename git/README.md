# git

Git 2.98's reading commands, on `lib` and `zip` alone: `status`, `diff`, `log`, `show`, `rev-parse`, `ls-files`, `ls-tree`, `cat-file`, `merge-base`, `rev-list --count`, `branch --show-current` and `remote -v`.

**Everything else goes to the original**, with the same arguments: commands that write, and any option, setting, attribute or kind of repository that ours doesn't know for certain (submodules in `status` and `diff`, conflicts, shallow clones, output to a terminal, errors). That costs about 0.4 ms. The original is looked for in `$BARE_GIT`, `/usr/libexec/bare/git` and `/usr/bin/git`. With `BARE_GIT_ONLY=1`, ours exits with 125 instead, which shows what it answers itself.

`compare.py` compares both: `history REPO` on a repository's commits, `calls FILE` on logged calls, `random` on made-up repositories. In Git's own test suite, 32,690 of the 32,712 checks that pass with the original pass with ours in front.

What differs:

- Ours doesn't use the commit-graph and multi-pack-index files, so it doesn't complain when they are damaged (21 checks), nor about a damaged tree cache in the index (1 check).
- `status` never writes a refreshed index. After many files were touched but not changed, it hands over, and the original does.
- A diff of hundreds of files takes more memory than the original's, because it works on every core: 18 MB against 12 for 20 commits of a large project.
- Counting or listing tens of thousands of commits takes about as long as the original, up to 10% more.
