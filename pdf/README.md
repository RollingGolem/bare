# pdftotext

Extracts horizontal, left-to-right text in reading order, with `-layout` or with `-raw`. Supports `-f`, `-l`, `-nopgbrk` and UTF-8. Reads standard Latin fonts and subsets with explicit Unicode maps, including Identity-H. Handles classic and compressed cross-reference tables, Flate and ASCII85 streams, and simple forms.

Conversion finishes in memory before writing to stdout or publishing a fresh file. The system tool handles stdin, existing destinations, symlinks, restricted or encrypted files, incremental updates, unsupported fonts and ambiguous layouts. Limits include 64 MiB of input, 8 MiB per decoded stream and 4,096 pages. With `BARE_ONLY=1`, a handoff exits 125.

Word spacing, columns and reading order are inferred from glyph positions. Unusual placement can differ from Poppler.
