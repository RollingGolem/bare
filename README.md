# bare

Why is software so much slower than it has to be? Why does it take more space, and more memory?

These are everyday tools written again, as small and fast as the hardware allows. **Nothing in them comes from outside**: no packages, no C library. They only use [our own library](lib), which grows as the tools need it. Each is one static file for x86-64 Linux.

| Program | Size | |
|---|---|---|
| `bare` | 809 KB | [grep and rg](grep), [find and xargs](find), [sed](sed), [cat, head, tail and ls](files), by the names of links to it. The originals take 5,379 KB |
| `agentsh` | 736 KB | [A bash-compatible shell](sh/NOTES.md) that reports failures hidden by an exit status |

They have the originals' options, output, messages and exit statuses: GNU grep 3.12, sed 4.10, findutils 4.11 and coreutils 9.11, and ripgrep 15.2. Each folder's README lists what differs.

`./build.sh` puts them in `bin/`. It needs Rust, and nothing else.

They go by the names of the tools they replace, because those are the names that people, scripts and AI agents use. On Fedora, `./package.sh install` puts them in place of the system's own, and `./package.sh undo` brings the originals back. [agents.sh](agents.sh) does the same inside Claude Code, which brings its own grep and find.

## Speed and memory

Median milliseconds and peak memory on a Ryzen 7 7800X3D, from `tests/bench.py`. The folder has 8,372 files, 819 MB.

| | bare | original | | bare | original |
|---|---|---|---|---|---|
| `cat`, small file | **0.19** | 0.38 | | **0.4 MB** | 2.3 MB |
| `cat -n`, 100 MB | **56** | 88 | | **0.9 MB** | 2.6 MB |
| `head -n 1000000` | **29** | 67 | | **0.5 MB** | 2.4 MB |
| `tail -n 1000000` | **33** | 62 | | **0.5 MB** | 2.4 MB |
| `ls` | **0.19** | 0.57 | | **0.4 MB** | 3.0 MB |
| `ls -l`, 10,000 files | **9.8** | 45 | | **4.0 MB** | 6.4 MB |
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
| 1 line piped | **0.22** | 0.53 | 1.43 | 0.87 |
| 2 MB, regex | **0.85** | 2.17 | 2.28 | 3.20 |
| 160 MB, rare word | **5.0** | 44.6 | 16.9 | 8.3 |
| 160 MB, `-ci` | **7.5** | 156 | 101 | 14.6 |
| 160 MB, regex | **5.9** | 97.3 | 60.6 | 35.3 |
| Folder, literal | **9.7** | 154 | 14.4 | 10.6 |
| Folder, regex | **11.2** | 183 | 15.3 | 12.4 |
| Folder, `-li` | 12.0 | 253 | 14.9 | **10.7** |
| Folder, 168,000 matches | 23.3 | 227 | 32.7 | **16.5** |
| Peak memory, 1 line | **0.13 MB** | 2.6 MB | 6.1 MB | 6.1 MB |

ripgrep and bgrep print a folder's results in a different order each time. Ours, like GNU's, never changes.

## The same results

Every distinct call in the logs of real coding agents that could be replayed gave the same output, messages and exit status as the original, but for live system data and help texts: 24,031 for grep, 6,565 sed scripts, 1,247 for rg, 318 for find, 15,838 for the rest. `tests/compare.py` holds about 1,500 more cases and makes random ones.
