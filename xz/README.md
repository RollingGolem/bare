# xz

`xz -dc`, `unxz -c`, `xzcat` and `xz -t` read concatenated, padded XZ streams with one LZMA2 filter per block. Checks can be none, CRC32, CRC64 or SHA-256. Independent blocks use up to eight workers within the `-T` limit.

The command verifies all inputs before writing or advancing stdin. It handles regular files and completely buffered, closed pipes. Output is held up to 64 MiB per request. Testing streams up to 1 GiB uses a rolling dictionary. Compression, named output, open pipes, environment options, unsupported filters, malformed input and requests outside the limits go to the original.

`Decoder::open(fd, start, len, retain)` inspects an embedded file range with positioned reads. Keep the file stable and open. `decode` supplies consecutive offsets and slices. Only success verifies the entire result. `from_file` and `from_slice` return verified bytes up to the caller's limit or 64 MiB, whichever is smaller.
