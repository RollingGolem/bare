# jq

jq 1.8.2 filters on `lib` alone. JSON, raw lines, `--seq` records and `--stream` events flow through the filter as they arrive. Generators let `first`, `limit` and predicates stop upstream work. Literal numbers retain decimal precision until arithmetic.

The native evaluator handles `-f` programs in regular files, non-recursive `def` with value and filter parameters, variables, updates, reductions, sorting, grouping, joins, path operations, dates, formatting, `--stream-errors` and common regular expressions. Bare compiles regexes and numeric `strptime` formats from literals or command-line variables.

Unsupported options and filters go to the original jq before reading stdin, input files or argument files. These include modules, recursive definitions, large expansions, program files over 1 MiB, dynamic patterns, some Oniguruma features and branching loop updates. Unicode regex classes and unusual numeric, time or error cases can differ. Native `walk` stops at 1,024 levels.

`BARE_ONLY=1 python3 tests/compare.py jq` checks native execution.
