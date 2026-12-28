# tar

Creates, lists and extracts GNU and ustar archives, including gzip. Reads common PAX headers and Zstandard. Supports old-style and grouped options, repeated `-C` on creation, member patterns, `-T` file lists (including `--null`), `-X` exclusions, `--strip-components`, `-O`, links, FIFOs, modes and modification times.

Reads regular files and archives buffered in a closed pipe. Checks headers, compressed streams and destination paths before extraction. Creates files exclusively under the destination and publishes new named archives only after writing the final record. Compressed input supports one gzip member or one dictionary-free Zstandard frame, up to 1 GiB decoded with an 8 MiB Zstandard window.

GNU tar handles live streams, replacement of existing files, privileged writes, sparse archives, extended permissions, unsafe or ambiguous paths, larger plans, other formats and unsupported options. `BARE_ONLY=1` reports these handoffs with status 125.
