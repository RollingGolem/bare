# File, text and system tools

Run `bin/bare --list coreutils` for the GNU coreutils 9.11 commands. The [dispatcher](../all/src/main.rs) also groups the commands by Fedora package, including procps-ng, psmisc, util-linux and binutils.

`cat`, `head` and `tail` let the kernel copy where possible. `ls` and `du` inspect large trees in parallel. `du` adds up the results in GNU order so the same hard link counts. `sort` uses the same comparisons in memory, on disk and for order checks.

In a command that T3's agents run, a `sleep` of 5 seconds or more also ends once nothing writes any more to a file the command names, and says so. Agents sleep to wait for a job and then read its log.

`cp`, `mv` and `install` inspect their operands before writing. Local `rsync` plans the transfer first. `patch` checks exact unified diffs against up to 128 files, with a 32 MiB limit each on patch and source data. It stages writes and publishes one file at a time. Fuzzy matches, in-place deletions and unsupported metadata go to GNU patch.

`journalctl` reads local snapshots. `nvidia-smi` supports read-only queries on the checked device and driver. Interactive, privileged and hardware-specific operations can require the original. Use `BARE_ONLY=1` to detect handoffs.

Run `python3 tests/compare.py cat du head tail ls sort wc cp patch` from the repository root. Known differences include

- The wording of some help, version and error messages.
- `du` says why it can't follow a broken link, and stops at the first wrong option letter.
- `du -a` of hundreds of thousands of files takes up to 20 MB, where GNU's takes 8.
