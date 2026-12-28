# grep and rg

GNU grep's options, patterns, messages and output, searching with every processor. And ripgrep's, on the same searcher.

- **All of GNU's options**, including `-P`, `--color` and `--include`. Also ugrep's `--ignore-files` (obey `.gitignore`), `--hidden` and `-J`, so it can replace the grep inside Claude Code.
- **Output in GNU's order**, although folders, long file lists and big files are searched in parallel.

## Design

| Step | How |
|---|---|
| Find | The pattern is reduced to a few short byte sequences that every match contains. An AVX2 search finds them 32 to 64 positions at a time, across line ends. A sequence that turns out common is dropped. |
| Check | A lazy DFA over bytes checks candidate lines, including UTF-8. The full matcher handles back-references, lookaround, ambiguous word boundaries and repeated anchors, and finds spans for `-o` and colour. |
| Read | 96 KB at a time into one buffer per thread, 32 KB first so that binary files are skipped quickly. No memory maps: they would be slower with many threads and small files. |
| Order | Each task owns a slot in a list that is in output order. Whichever thread finishes the next one in line writes it. |
| Memory | The earliest task is always done first, and little output may wait for its turn, however much there is. |
| Big files | From 4 MB on, in parts of 1 MB. Line numbers are filled in as the parts come out. |

## Differences from GNU grep

- Next to lines with broken characters, GNU repeats `--` and drops the rest of the context. We print it.
- Repeated groups with anchors can select different lines. Back-references can differ when several copies or empty alternatives close at the same position.
- `-P` lacks recursion, conditionals and verbs. PCRE2 optimizations and resource limits can change results.
- `[0-9]` and other digit ranges are only those digits. GNU picks lines that way too, but `-o` and sed's `s` then also take others, such as `²` and `۶`.
- Only UTF-8 and C locales. Every `ll_CC` locale behaves like en_US.
- Folders with over 10,000 entries aren't sorted by inode.

## Differences from ripgrep

`rg` has ripgrep 15.2's options, ignore rules, file types, colours and JSON.

- **Results always come sorted by path,** as with `--sort path`, but on every processor.
- **More patterns work:** look-around and back-references without `-P`, and `{` and other marks that ripgrep rejects stand for themselves. A pattern with a line end in it is several patterns, as in grep.
- Matches without a length are never inside a character, so `-r` can't break one.
- A binary file is reported as matching with `-B`, `-C` and `--passthru` too, where ripgrep says nothing. With `-c`, `-m` counts without `-A`'s lines.
- `-E` for anything but UTF-8 and UTF-16 runs `iconv`; `-z` runs the usual programs, as in ripgrep.
- Accepted but without effect: `--debug`, `--trace`, `--mmap`, the regex size limits and `--hostname-bin`. There is no `--generate`.
- Where a folder has far more matches than anyone could read, keeping them in order takes up to twice ripgrep's memory. Everything else takes less.

## Tests

`tests/compare.py` compares with the system's GNU grep on `tests/cases.txt` and random searches; `compare.py calls FILE` replays a list of real ones. `tests/bench.py TREE [name=path ...]` times it against others. rg's cases are with the other tools' in [tests](../tests).
