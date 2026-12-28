# archive

`zip` creates fresh archives from files and directories with levels 0 through 9, recursion and simple include and exclude patterns. It rechecks pinned inputs before publishing the archive. Output to `-` is staged in memory with a 64 MiB limit.

`unzip` and `zipinfo` list, filter, test and read stored or deflated ZIP members. Extraction checks member paths, file types, destination collisions and CRCs before creating directories. It publishes complete files without following symlinks or replacing existing names.

`gzip`, `gunzip` and `zcat` handle streams, concatenated members, listing, testing and fresh files with `-k`. Compression supports levels 1 through 9. The [zip](../zip) crate supplies DEFLATE for these commands and Git.

`rpm2cpio` and `rpm2archive -n -f cpio` unpack supported gzip or Zstandard RPM payloads up to 13 MiB.

[Zstandard](../zstd) supports level 3 compression of a single input to stdout or a new file, plus `zstd -dc`, `zstd -t` and their aliases. The encoder uses a 2 MiB history. Frame bytes, compressed size and size reports can differ from the distribution encoder.

[bzip2](../bzip2) compresses to stdout at levels 1 through 9. Both bzip2 and [XZ](../xz) decode to stdout and test streams. Their original commands handle named output files.

Other cases go to the original command, including encrypted archives, ZIP64 directories, links, overwrites, source removal and gzip recursion. `BARE_ONLY=1` makes a handoff exit 125.
