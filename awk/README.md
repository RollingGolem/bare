# awk and gawk

Inline programs and script files with `-F`, `-v`, `-e`, `-f`, `-E` or `-b`. Includes ranges, file hooks, loops, arrays, field edits, plain `getline`, regex matching and substitution, UTF-8 strings, arithmetic and formatted output. Functions can be called before their definitions. Scalars pass by value, arrays by reference, and omitted arguments are local. Simple rules and function calls scan input in 64 KiB blocks and split only the fields they use.

The whole program is checked before `BEGIN` or input. GNU awk takes over for programs above 32 KiB, scripts from stdin or pipes, recursive or deep calls, conflicting argument types, jumps out of expressions, redirections, external commands, nested arrays, computed formats and patterns, special field modes and other unsupported constructs. A read-only `-v` value can supply a pattern.

The target is GNU awk 5.4.1 in C and UTF-8 locales. Unusual regex captures, invalid multibyte data, math rounding and diagnostic locations can differ. An empty substitution match advances past a NUL byte even in UTF-8, where GNU awk can stall.

All 2,605 screened inline calls (2,284 programs) matched GNU awk's output, diagnostics and status on three sets of synthetic input with fallback disabled. Run `python3 awk/compare.py BARE GAWK` with the two executable paths for a quick check.

Median CPU milliseconds on a Ryzen 7 7800X3D, seven interleaved runs on 250,000 seven-field records (9.48 MB), output to `/dev/null`. The one-line case uses 55 runs. Peak memory on the large cases below was 0.50–0.75 MiB for the standalone test build, 4.47–4.63 MiB for GNU awk and 0.70 MiB for BusyBox.

| Program | bare | GNU 5.4.1 | BusyBox 1.38 |
|---|---:|---:|---:|
| One line, `{print $2}` | 0.11 | 0.79 | 0.13 |
| `END{print NR}` | 2.5 | 13.8 | 39.5 |
| `{print $2}` | 16.0 | 39.8 | 162.6 |
| `{print $NF}` | 11.8 | 60.3 | 165.5 |
| `NR>=91100 && NR<=91140` | 2.9 | 25.5 | 134.8 |
| `/^key[1-3] /{print $2}` | 13.4 | 74.2 | 191.4 |
| `{s+=$2} END{print s}` | 14.8 | 45.5 | 153.2 |
| `{printf "%-8s %06d %.2f\n",$1,$2,$3/10}` | 72.5 | 285.1 | 548.5 |
