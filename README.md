# bare

Why is software so much slower than it has to be? Why does it take more space, and more memory?

Everyday tools in `no_std` Rust for x86-64 Linux. They share [our runtime](lib), use Linux system calls directly and build offline with no external crates or C library.

```sh
./build.sh
bin/bare --list
bin/bare --list coreutils
bin/bare wc -l README.md
```

The RPM routes 196 names through five static PIE executables. `journalctl`, `nvidia-smi`, `rsync` and `systemctl` have separate executables for their SELinux labels. The [shell](sh/NOTES.md) builds as `bin/agentsh` and stays out of the system package.

| Area | Implementations |
|---|---|
| Search | [grep and rg](grep), [find and xargs](find), [fd](fd), [sed](sed) |
| Files and text | [Coreutils, patch and system tools](files), [diff](diff), [awk](awk), [jq](jq), [bc](bc) |
| Archives | [tar](tar), [ZIP, gzip, Zstandard and RPM](archive), [XZ](xz), [bzip2](bzip2), [cpio](files/src/cpio.rs) |
| Development | [Git](git), [Python](py), [sqlite3](sqlite), [curl](curl), [perf](perf), [systemctl](systemctl) |
| Desktop | [Task manager](tasks) |
| Images and media | [ImageMagick](image), [ffmpeg](ffmpeg), [ffprobe](media), [pdftotext](pdf) |

## Installation and compatibility

On Fedora, `./package.sh` caches reference tools and builds an RPM. `./package.sh install` installs it. `./package.sh undo` restores the distribution programs offline. [agents.sh](agents.sh) is the `CLAUDE_ENV_FILE` hook for Claude Code's shell.

The package replaces grep, ripgrep, sed and findutils. For other commands it keeps the installed executable under `/usr/libexec/bare` and updates the links when the distribution package changes. Those paths show up as changed in `rpm -V`. List them with `bare --list system`. Existing aliases such as `awk` follow their target.

Native coverage varies by command. For example, Git writes, TLS transfers and video codecs outside [ffmpeg's supported formats](ffmpeg) run the original. Set `BARE_ONLY=1` to turn ordinary handoffs into exit status 125. Git and Python use `BARE_GIT_ONLY=1` and `BARE_PY_ONLY=1`. A handoff adds startup time. The saved programs and the cache also take disk space.

## Security

The kernel randomizes the image on systems with ASLR. The [runtime](lib/src/rt.rs) applies packed relative relocations and makes RELRO read-only before dispatch. Failure stops the program. Code and data are separate, stacks are non-executable and the [Python JIT](py/src/jit.rs) changes fresh pages from writable to executable exactly once. The runtime also requests `mseal` to lock these permissions on kernels that support it.

All crates deny or forbid unsafe code by default. Prefer checked Rust whenever it can match the speed. Each exception needs a reason, such as a Linux ABI, a CPU feature check or a measured speedup. Release builds omit panic locations to reduce relocations. These protections do not sandbox commands or their fallbacks.

[Python](py#handoff) stages batch writes and preserves stdin until it commits to a single execution.

## Checking a build

While editing, `PROFILE=fast ./build.sh -p all --bin bare` rebuilds without link-time optimization. Measure and package with the default profile.

```sh
cargo test --offline -p bare --test hardening -p py --test handoff
python3 tests/compare.py cut wc sort cp patch jq tar zstd
./build.sh -p bare --example bench
N=61 target/release/examples/bench wc sort patch awk jq tar zstd
```

The [benchmark](lib/tests/bench.rs) uses generated inputs, checks the results before timing and alternates which program runs first. It records best and median elapsed and CPU time and median peak RSS. The [workloads](lib/tests/commands.txt) compare against the cache from `package.sh`. Set `OURS=/usr/bin` to check an installed package, including the Rust hardening and handoff tests. Set `ORIG` to change the reference directory. Set `BASELINE` to a second build’s bin directory to compare builds with the same reference fixtures. Live process data and randomized output need separate checks. [systemctl](systemctl) and [journalctl](tests/journalctl.sh) use isolated fixtures.

## Speed and memory

On Fedora 45 the five executables total 6.24 MB. Distribution programs total 45.71 MB excluding Python, shared libraries and aliases. Retaining the originals increases the installed size.

The [261 native workloads](lib/tests/commands.txt) ran in 61 alternating pairs each on a Ryzen 9 9950X3D with DDR5-4600. Elapsed times include startup.

Static PIE, full RELRO and the page protections cost about 21 µs per start, measured on a Ryzen 7 7800X3D: 21% for workloads under 200 µs and 1% for those of 1 ms or more.

### Fedora comparison

Bare was faster on 258 of 261 workloads by both best and median elapsed time. Across all workloads the median speedup was 2.45× using best times and 2.26× using medians. The median reduction in peak RSS was 1,704 KiB.

Fedora was faster for SHA-384 (3.6%), SHA-512 (2.8%) and `wc -mL` on dense non-ASCII text (7%). In 131 pairs pinned to one CPU the same three were slower, by 3.8%, 3.8% and 6.3%, and Zstandard compression was even.

For `tar -xOzf`, more than 8 MiB of selected data can require a second decompression pass to validate the archive before writing.

Selected median elapsed times in milliseconds and median peak RSS in MiB.

| Workload | bare ms | Fedora ms | bare MiB | Fedora MiB |
|---|---:|---:|---:|---:|
| wc -l, 8 KiB | 0.098 | 0.241 | 1.0 | 2.7 |
| grep -Ec, 16 MiB | 0.87 | 7.53 | 1.5 | 2.9 |
| rg -c, 16 MiB | 0.81 | 4.42 | 1.5 | 21.7 |
| awk, 32,768 lines | 0.85 | 4.11 | 1.5 | 4.8 |
| jq, 32,768 records | 7.51 | 23.91 | 1.5 | 4.0 |
| tar -xOzf, 2.18 MB output | 1.34 | 2.02 | 3.3 | 3.2 |
| pdftotext -layout, 50 pages | 1.56 | 15.07 | 2.0 | 20.1 |
| sha512sum, 16 MiB | 11.85 | 11.51 | 1.0 | 3.7 |
| zstd -qc, 2.18 MB input | 2.29 | 2.30 | 3.5 | 5.4 |
| zstd -dc, 2.18 MB output | 1.02 | 1.33 | 3.0 | 4.6 |

See the [Python benchmarks](py#times), [Git history workloads](git#history) and [large-file benchmark](tests/bench.py) for other inputs.

## Compatibility checks

`tests/compare.py` checks output, diagnostics, exit status and file changes. It also generates random cases. The fixed suite matched 2,841 of 2,842 comparisons. Without a controlling terminal, `xargs -o` reports the error and returns 125. GNU also prints an assertion failure.

Replayed calls cover about 29,900 uses of grep, 20,200 of sed, 15,200 of rg, 800 of find, 1,300 of du and 37,000 of cat, head, tail and ls. Differences include live data, help text, some rejected patterns and binary input.
