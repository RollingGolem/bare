# fd

Fedora fd-find 10.5.2. Searches names or full paths by regex, glob, substring and exact match. Supports smart case, multiple roots, depth, type, extension and size filters, exclusions, symlinks, pruning, quiet queries, NUL output and path templates. Reads local and parent .fdignore, .ignore, .gitignore and Git exclusions.

Wide directories share up to eight workers. Searches returning at most 1,000 paths sort them by component. Larger results use traversal order. Fedora streams large or slow searches in variable order.

The search buffers paths before printing so it can hand off cleanly to Fedora. Limits include 16 MiB of paths, 8 MiB per directory listing, 128 levels and 64 KiB per ignore file. Unfamiliar patterns and Git layouts, global ignore configuration, terminal styling, result limits, external commands, privileged use and other unsupported options go to Fedora.

From the repository root, run `nice -n8 python3 fd/test.py bin/fd`. For benchmarks, first run `nice -n8 ./build.sh -j2 -p bare --example peak` and add `--bench` to the test command. Both use generated trees and `BARE_ONLY=1` for native comparisons.
