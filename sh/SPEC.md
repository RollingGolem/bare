# agentsh

A small, fast, bash-compatible shell for running AI agents' commands on Linux x86-64. It also reports failures that a command's own exit status hides, such as `./build.sh | tail`.

## Running

- `agentsh -c 'CMD' [NAME ARGS...]`, `agentsh FILE [ARGS...]`, or a script on stdin.
- `-l` (combinable, as in `-lc`; read `/etc/profile`, then the first of `~/.bash_profile`, `~/.bash_login`, `~/.profile`), `-e -u -x -f -C`, `-o NAME`, `-O NAME`.
- `-n`: parse only. Exit 0 if the syntax is valid, 2 (with a message on stderr) if not.
- Never interactive: no prompt, line editing, history or terminal job control.

A typical call from an agent:

    agentsh -c "source SNAPSHOT.sh 2>/dev/null || true && \builtin shopt -u extglob failglob 2>/dev/null || true && { \builtin unalias -- 'which'; \builtin unset -f -- 'which'; } >/dev/null 2>&1 || true && eval 'THE COMMAND' < /dev/null && pwd -P >| /tmp/cwd"

THE COMMAND is anything an agent writes: multi-line scripts, heredocs feeding python, nested quoting, loops, background jobs, process substitution, long pipelines.

## Behaviour

Match GNU bash 5.3 in stdout, exit status, files written, and whether anything goes to stderr (wording is free). Report `BASH_VERSION`/`BASH_VERSINFO` as 5.3. Cover the bash language as widely as you can: all quoting and expansions, indexed and associative arrays, arithmetic, `[[ ]]` with `=~`, globs and extglob, brace expansion, functions, every redirection form, heredocs, here-strings, process substitution, coprocesses, background jobs and `wait`, traps, aliases, `set`/`shopt` options, `PIPESTATUS` and the other special variables, and the builtins. Arbitrary non-UTF-8 bytes must pass through unchanged. External programs (`ls`, `grep`, ...) stay external.

## Failure reports

Off unless the environment variable `SHELL_REPORT` is set and isn't empty or `0`. If it starts with `/`, append reports to that file; with `+/`, also start each line with the time and process. Otherwise write them to the shell's original stderr, on a private close-on-exec descriptor of 200 or higher, so the command's own redirections never catch them. The shell takes the variable out of its environment, so scripts it runs don't report, and hands it on only to a program that `exec` replaces it with. A shell called `sh` never reports. Reporting never changes what a command does or returns.

Each shell process collects its own failures and writes them when it exits (or just before it execs another program):

    [shell] exit 1: cat nope
    [shell] exit 2 in stage 1 of 2: ls nope (x3)

**What is a failure**

- Every non-last stage of a foreground pipeline with a non-zero status, except 141 (SIGPIPE). This holds even in `if`, `||` and similar contexts.
- A simple command, `( )` subshell, `[[ ]]`, `(( ))`, failed redirection, or last pipeline stage with a non-zero status, wherever bash's `ERR` trap would fire: not in an `if`/`while`/`until` condition, not before `&&` or `||`, not after `!`, not in the background.

**Exceptions**

- Status 1 is an answer, not a failure, from: `grep egrep fgrep zgrep rg ugrep diff cmp test [ [[ (( let expr pgrep pkill pidof which type read`, and from `command -v`. Match on the base name of the first word after any `VAR=value`.
- A function, `eval`, `source` or `.` that only passes on the status of a failure already reported inside it isn't reported again.
- When a shell or subshell exits with the status of its latest reported whole command (not a non-last stage), and no other command finished after it, drop that report: the status is already visible.
- Forked children (subshells, stages, substitutions) start with an empty list and follow the same rules, but `<( )` and `>( )` never drop their final report.

**Format**

- TEXT is the command's source with whitespace runs collapsed to one space, cut to 100 bytes plus `...`. Its first word must match the source.
- Identical reports merge into one line with ` (xN)`. Order is first occurrence. After 20 distinct reports, count the rest as `[shell] N more failures`.

| Command | Reports |
|---|---|
| `false \| tail -1` | `[shell] exit 1 in stage 1 of 2: false` |
| `seq 1 1000000 \| head -1` | none |
| `cat nope; echo ok` | `[shell] exit 1: cat nope` |
| `cat nope` | none |
| `cat nope \|\| echo fallback` | none |
| `f(){ return 3; }; f; echo z` | `[shell] exit 3: f` |
| `x=$(cat nope); echo hi` | `[shell] exit 1: x=$(cat nope)` |
| `false \| grep x` | `[shell] exit 1 in stage 1 of 2: false` |

## Reference and judging

- The reference is a real bash 5.3 with these reports built in.
- Judged in this order: correct behaviour and reports, bugs (crashes, hangs, leaks), speed (startup, `$(...)`, pipelines, loops, large expansions, `-n` on big scripts), memory, binary size.
