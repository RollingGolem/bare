# ffprobe

FFprobe 9.0.3 metadata for one local regular file at `-v error` or quieter. `-show_entries`, `-show_format`, `-show_streams`, simple `-select_streams`, `-count_frames` and `-count_packets` work with default, CSV, compact, JSON and flat output.

Supported layouts include nonfragmented MP4 and QuickTime with constant-rate AVC or MPEG-4 video, AAC-LC and PCM, finite WebM and Matroska, PCM WAV, FLAC, Ogg Vorbis and Opus, Xing MP3, PNG, baseline JFIF, BMP, GIF and lossy WebP.

Other options, protocols, stdin and unrecognized layouts go to the original before output. `BARE_ONLY=1` makes handoffs exit 125. Metadata and counts use container indexes, packet headers and available checksums. Damage inside compressed audio or video can escape these checks and cause decoder diagnostics or different counts in the original.
