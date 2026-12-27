# agentsh notes

Rust, `no_std` + `alloc`, no crates and no C library. `./build.sh` builds, `tests/run.sh [N]` compares every case in `tests/cases.txt` with `report-bash`.

## Design

| File | Role |
|---|---|
| `parse.rs`, `ast.rs` | Scannerless recursive descent, one complete command at a time (so aliases and `shopt` take effect on the next line). `$(...)` is parsed eagerly; arithmetic, heredoc bodies and backticks on first use. |
| `expand.rs`, `pattern.rs` | One `Sink` per word: splitting, quoting ranges, globbing. Patterns are matched by a bit-parallel NFA, or by backtracking when extglob is involved. |
| `arith.rs` | Compiled once per expression; `$x` operands become holes, with a textual fallback when a value isn't a plain number. |
| `vars.rs`, `shell.rs` | Names are interned to indexes, variables live in a flat table, `local` saves and restores. Associative arrays iterate in bash's order. |
| `exec.rs` | Tree walker, redirection plans, processes, traps, reports. |
| `print.rs` | Canonical source text for `declare -f`, reports and `$BASH_COMMAND`. |
| `heap.rs` | Single-threaded size-class allocator. |

Where the speed comes from:

- External programs start through a `CLONE_VM \| CLONE_VFORK` child. FIFOs and `/dev/tcp` targets of background, pipeline and `$(...)` commands use a real fork, because opening them can block.
- `$(echo ...)`-style substitutions and a leading `echo`/`printf` pipeline stage run without a process when their words have no side effects.
- Builtin output stays buffered across commands only while nobody can observe the delay: stdout is a file or pipe, no background child exists, and it is flushed before any fork, exec, blocking call, file test or redirection, and at least every 200 commands.
- Constant patterns in `${x##*/}` and the like are compiled once; `*c` and `c*` trims are byte searches.
- Glob results sort by 16 first-level weights past their common start. Only ties build whole sort keys.
- Functions and ordinary builtins without redirections or assignments skip the general command path.
- `read` peeks ahead (`lseek` back on files, `tee(2)` on pipes) and hands unused input back before anything else can run.

Internal descriptors sit at 300 and above, the report descriptor at 200 and above; it moves if a script claims its number.

## In place of a C library

`rt.rs` (entry, system calls, memory), `heap.rs` (allocator), `sys.rs` (the C-named interface the shell calls), `regex.rs`, `locale.rs`, `num.rs` (long double printf and strtold), `time.rs`, `net.rs` (passwd, hosts, DNS).
`tools/gen_tables.py` writes `tables.rs` and `locale.bin` from glibc's answers. `tests/glibc/fuzz.py [KINDS] [N] [SEED]` compares every piece with the system's glibc on random input.

Differences from glibc:

- Every `ll_CC` locale behaves like en_US (names, dates, sort order), and is accepted even if it isn't installed.
- Accounts come from `/etc/passwd` only, not from systemd or a directory service. Host names come from `/etc/hosts` and DNS.
- About 1 in 1,000 adversarial random regexes sets groups differently, nearly all with anchors or empty matches inside repeats. About 1 in 10,000 matches differently; several of those looked at were glibc missing or misplacing a match.
- Back-references give up after 50 million steps.
- Some letter plus mark pairs that glibc sorts as one letter (such as U+0418 U+0306) sort as two.
- glibc's `strcoll` and `strxfrm` disagree about some names where punctuation follows a digit (`1_a`, `_1a`). Sorting follows `strxfrm`; bash follows `strcoll`.

## Known gaps

- `-n` always returns 2 for a syntax error, as the spec says. `report-bash -n -c` returns 1 or 127 for some.
- Accepted but do nothing: `bind`, `complete`, `compopt`, `fc`, `history`. `help` is a stub. No job control (`fg`, `bg`, `set -m`).
- POSIX mode only affects a few details; `compatNN` and most interactive `shopt` options are stored but unused.
- Runaway recursion stops with an error (status 1) at about 7 MB of stack; bash crashes with 139.
- A few malformed inputs (unclosed `$((`, odd quotes inside `${...}`) are diagnosed with a different status than bash's.
- `BASH_ARGC`/`BASH_ARGV` are always empty, even with `extdebug`.
- Namerefs to array elements and circular namerefs differ in corner cases; bash's nameref warnings are not printed.
- Only UTF-8 and C locales: no other charsets.
