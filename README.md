# bare

Why is software so much slower than it has to be? Why does it take more space, and more memory?

These are everyday tools written again, as small and fast as the hardware allows. **Nothing in them comes from outside**: no packages, no C library. They only use [our own library](lib), which grows as the tools need it. Each is one static file for x86-64 Linux.

| Program | Size | |
|---|---|---|
| `bare` | 1,652 KB | [grep and rg](grep), [find and xargs](find), [sed](sed), [cat, du, head, tail and ls](files), whose originals take 5,490 KB, [git's reading commands](git) and [Python for scripts](py), by the names of links to it |
| `agentsh` | 736 KB | [A bash-compatible shell](sh/NOTES.md) that reports failures hidden by an exit status |

`git` answers what only reads and `python3` runs scripts that need few modules; both leave the rest to the original. The others stand alone.

They have the originals' options, output, messages and exit statuses: GNU grep 3.12, sed 4.10, findutils 4.11 and coreutils 9.11, ripgrep 15.2, git 2.98 and Python 3.15. Each folder's README lists what differs.

`./build.sh` puts them in `bin/`. It needs Rust, and nothing else.

They go by the names of the tools they replace, because those are the names that people, scripts and AI agents use. On Fedora, `./package.sh install` puts them in place of the system's own, and `./package.sh undo` brings the originals back. [agents.sh](agents.sh) does the same inside Claude Code, which brings its own grep and find.

## Speed and memory

Median milliseconds and peak memory on a Ryzen 7 7800X3D, from `tests/bench.py`. The folder has 8,383 files, 972 MB.

| | bare | original | | bare | original |
|---|---|---|---|---|---|
| `cat`, small file | **0.19** | 0.38 | | **0.4 MB** | 2.3 MB |
| `cat -n`, 100 MB | **56** | 88 | | **0.9 MB** | 2.6 MB |
| `head -n 1000000` | **29** | 67 | | **0.5 MB** | 2.4 MB |
| `tail -n 1000000` | **33** | 62 | | **0.5 MB** | 2.4 MB |
| `ls` | **0.19** | 0.57 | | **0.4 MB** | 3.0 MB |
| `ls -l`, 10,000 files | **9.8** | 45 | | **4.0 MB** | 6.4 MB |
| `du -s`, folder | **2.6** | 19 | | **1.1 MB** | 2.7 MB |
| `du -sh`, 307,000 files | **41** | 510 | | **7.1 MB** | 7.7 MB |
| `sed s///`, 100 MB | **83** | 237 | | **1.0 MB** | 3.0 MB |
| `sed -E` with groups, 2 MB | **6.6** | 31 | | **1.0 MB** | 3.1 MB |
| `find -name`, folder | **1.3** | 13 | | **0.5 MB** | 4.0 MB |
| `find -type f -size`, folder | **2.4** | 20 | | **0.6 MB** | 3.9 MB |
| `find -exec +`, folder | **1.7** | 14 | | **1.7 MB** | 3.9 MB |
| `rg`, small file | **0.33** | 1.25 | | **0.8 MB** | 6.1 MB |
| `rg`, 100 MB, regex | **8.3** | 59 | | **9.2 MB** | 112 MB |
| `rg`, folder | **11** | 26 | | **3.6 MB** | 8.6 MB |
| `rg`, folder, 113 MB of matches | **45** | 128 | | **27 MB** | 98 MB |
| `rg --files`, folder | **1.7** | 5.9 | | **2.3 MB** | 7.3 MB |

Where the kernel does all the work, as when `cat` copies a big file, they are level.

## grep

Median milliseconds on a busy Ryzen 7 7800X3D. The folder has 8,372 files, 819 MB.

| | bare | GNU 3.12 | ripgrep 15.2 | bgrep 0.1.9 |
|---|---|---|---|---|
| 1 line piped | **0.21** | 0.56 | 1.29 | 0.85 |
| 2 MB, regex | **1.03** | 2.13 | 2.42 | 3.20 |
| 160 MB, rare word | **3.7** | 39 | 14 | 6.2 |
| 160 MB, `-ci` | **5.5** | 140 | 85 | 10 |
| 160 MB, regex | **4.7** | 93 | 57 | 33 |
| Folder, literal | **6.9** | 147 | 12 | 8.7 |
| Folder, regex | **7.0** | 174 | 13 | 10 |
| Folder, `-li` | **7.1** | 248 | 13 | 8.9 |
| Folder, 168,000 matches | **12** | 224 | 29 | 14 |
| Peak memory, 1 line | **0.5 MB** | 2.7 MB | 6.1 MB | 6.1 MB |

ripgrep and bgrep print a folder's results in a different order each time. Ours, like GNU's, never changes.

## git

Median milliseconds and peak memory, in a repository with 3,400 commits and, for the last two, git's own.

| | bare | git 2.98 | bgit 0.4.0 | | bare | git | bgit |
|---|---|---|---|---|---|---|---|
| `rev-parse HEAD` | **0.37** | 0.82 | 1.56 | | **0.9 MB** | 5.1 MB | 10 MB |
| `status --short` | **0.92** | 2.02 | 2.57 | | **1.5 MB** | 6.6 MB | 13 MB |
| `log --oneline -5` | **0.49** | 1.16 | 2.69 | | **1.4 MB** | 6.3 MB | 15 MB |
| `diff --stat` | **0.60** | 1.09 | 2.52 | | **1.1 MB** | 5.3 MB | 14 MB |
| `show --stat HEAD` | **8.9** | 32 | 29 | | **10 MB** | 12 MB | 22 MB |
| `diff HEAD~20` | **12** | 36 | 28 | | 18 MB | **12 MB** | 31 MB |
| `log --oneline`, 80,000 commits | 372 | 412 | **53** | | **49 MB** | 70 MB | 93 MB |
| `rev-list --count`, the same | 353 | 321 | **46** | | **49 MB** | 69 MB | 81 MB |

## python3

Processor time in ms and peak memory. More: [py](py).

| | bare | Python 3.15 | PyPy 8 |
|---|---|---|---|
| Edit a file | **0.4**, 1 MB | 8.3, 11 MB | 21, 63 MB |
| Count 4.8 million words | **258**, 32 MB | 528, 316 MB | 632, 416 MB |
| JSON log and regex | 242, 2 MB | 369, 12 MB | **232**, 74 MB |
| Whole numbers in a loop | **31**, 1 MB | 2,118, 10 MB | 47, 60 MB |
| Matrix | **18**, 2 MB | 220, 14 MB | 24, 62 MB |
| Small objects | 42, 1 MB | 201, 10 MB | **13**, 60 MB |

## The same results

Every distinct call in the logs of real coding agents that could be replayed gave the same output, messages and exit status as the original, but for live system data, help texts, a few patterns that ripgrep rejects and we accept, and one sed call on a binary file: about 29,900 for grep, 20,200 for sed, 15,200 for rg, 800 for find, 1,300 for du and 37,000 for cat, head, tail and ls. `tests/compare.py` holds about 1,500 more cases and makes random ones.
