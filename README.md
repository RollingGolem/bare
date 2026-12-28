# bare

Why is software so much slower than it has to be? Why does it take more space, and more memory?

Everyday tools in `no_std` Rust for x86-64 Linux. They share [our runtime](lib), use Linux system calls directly and build offline with no external crates or C library.

```sh
./build.sh
bin/bare --list
bin/bare --list coreutils
bin/bare wc -l README.md
```

The RPM routes 196 names through five static PIE executables. The runtime applies packed relative relocations and makes the RELRO pages read-only before dispatch. Code, data and non-executable stacks have separate permissions. `journalctl`, `nvidia-smi`, `rsync` and `systemctl` have separate executables for their SELinux labels. The [shell](sh/NOTES.md) builds as `bin/agentsh` and stays out of the system package.

| Area | Implementations |
|---|---|
| Search | [grep and rg](grep), [find and xargs](find), [fd](fd), [sed](sed) |
| Files and text | [Coreutils, patch and system tools](files), [diff](diff), [awk](awk), [jq](jq), [bc](bc) |
| Archives | [tar](tar), [ZIP, gzip, Zstandard and RPM](archive), [XZ](xz), [bzip2](bzip2), [cpio](files/src/cpio.rs) |
| Development | [Git](git), [Python](py), [sqlite3](sqlite), [curl](curl), [perf](perf), [systemctl](systemctl) |
| Images and media | [ImageMagick](image), [ffmpeg](ffmpeg), [ffprobe](media), [pdftotext](pdf) |

## Installation and compatibility

On Fedora, `./package.sh` caches reference tools and builds an RPM. `./package.sh install` installs it. `./package.sh undo` restores the distribution programs offline. [agents.sh](agents.sh) is the `CLAUDE_ENV_FILE` hook for Claude Code's shell.

The package replaces grep, ripgrep, sed and findutils. For other commands it keeps the installed executable under `/usr/libexec/bare` and updates the links when the distribution package changes. Those paths show up as changed in `rpm -V`. List them with `bare --list system`. Existing aliases such as `awk` follow their target.

Native coverage varies by command. For example, Git writes, TLS transfers and video codecs outside [ffmpeg's supported formats](ffmpeg) run the original. Set `BARE_ONLY=1` to turn ordinary handoffs into exit status 125. Git and Python use `BARE_GIT_ONLY=1` and `BARE_PY_ONLY=1`. A handoff adds startup time. The saved programs and the cache also take disk space.

## Checking a build

```sh
cargo test --offline -p bare --test hardening -p py --test handoff
python3 tests/compare.py cut wc sort cp patch jq tar zstd
./build.sh -p bare --example bench
N=31 target/release/examples/bench wc sort patch awk jq tar zstd
```

The [benchmark](lib/tests/bench.rs) uses generated inputs, checks the results before timing and alternates which program runs first. It records best and median elapsed and CPU time and median peak RSS. The [workloads](lib/tests/commands.txt) compare against the cache from `package.sh`. Use `ORIG` and `OURS` to point the checks at other directories. Set `BASELINE` to a second build’s bin directory to compare builds with the same reference fixtures. Live process data and randomized output need separate checks. [systemctl](systemctl) and [journalctl](tests/journalctl.sh) use isolated fixtures.

## Speed and memory

On Fedora 45 the five executables total 5.99 MB. The distribution programs total 45.71 MB excluding Python, shared libraries and aliases. Keeping originals for compatibility increases the installed size.

On a Ryzen 7 7800X3D, the installed commands had lower best and median elapsed times on all 261 [native workloads](lib/tests/commands.txt) over 31 alternating pairs. The median speedup was 2.57×. Parallel searches can use more CPU, and some workloads use more peak memory.

Outside that run, Fedora had faster best times for SHA-224 and SHA-256 on 16 MiB over 131 pairs pinned to one CPU. Two of six 16 MiB gzip archives took longer to extract with `tar -xOzf`. Beyond 8 MiB of selected data, tar can decompress twice to validate the archive before writing.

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

Median milliseconds and peak memory in a repository with 3,400 commits. See [history benchmarks](git#history) for packed repositories with and without a commit graph.

| | bare | git 2.98 | bgit 0.4.0 | | bare | git | bgit |
|---|---|---|---|---|---|---|---|
| `rev-parse HEAD` | **0.37** | 0.82 | 1.56 | | **0.9 MB** | 5.1 MB | 10 MB |
| `status --short` | **0.92** | 2.02 | 2.57 | | **1.5 MB** | 6.6 MB | 13 MB |
| `log --oneline -5` | **0.49** | 1.16 | 2.69 | | **1.4 MB** | 6.3 MB | 15 MB |
| `diff --stat` | **0.60** | 1.09 | 2.52 | | **1.1 MB** | 5.3 MB | 14 MB |
| `show --stat HEAD` | **8.9** | 32 | 29 | | **10 MB** | 12 MB | 22 MB |
| `diff HEAD~20` | **12** | 36 | 28 | | 18 MB | **12 MB** | 31 MB |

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

## Compatibility checks

`tests/compare.py` checks output, diagnostics, exit status and file changes. It also generates random cases. Replayed calls cover about 29,900 uses of grep, 20,200 of sed, 15,200 of rg, 800 of find, 1,300 of du and 37,000 of cat, head, tail and ls. Differences include live data, help text, some rejected patterns and binary input. When no controlling terminal exists, `xargs -o` reports the terminal error and returns 125 without GNU's extra assertion failure.
