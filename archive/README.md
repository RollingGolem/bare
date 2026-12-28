# archive

`zip` creates fresh archives from files and directories with levels 0 through 9, recursion and simple include and exclude patterns. It rechecks pinned inputs before publishing the archive. Output to `-` is staged in memory with a 64 MiB limit. DEFLATE choices can change compressed bytes and reported savings.

`unzip` and `zipinfo` list, filter, test and read stored or deflated ZIP members. Extraction checks member paths, file types, destination collisions and CRCs before creating directories. It publishes complete files without following symlinks or replacing existing names.

`gzip`, `gunzip` and `zcat` handle streams, concatenated members, listing, testing and fresh files with `-k`. Compression supports levels 1 through 9. The `zip` crate supplies DEFLATE for these commands and Git.

Other cases go to the original command, including encrypted archives, ZIP64 directories, links, overwrites, source removal and gzip recursion. `BARE_ONLY=1` makes a handoff exit 125.
