# ffmpeg

FFmpeg 9.0.3 at `-v error` or quieter, with local regular files or bounded `lavfi` sources. Use `-nostdin` for jobs launched from a terminal.

* Mono or stereo raw PCM, WAV, 16/24-bit FLAC and `anullsrc`. Trim, change gain, convert sample formats, mix supported channel layouts, write PCM or WAV, or copy FLAC packets.
* Raw video, progressive YUV4MPEG2, PNG frames and numbered sequences, binary PGM/PPM, BMP, `color`, `testsrc`, `rgbtestsrc` and `yuvtestsrc`. Select frames, change frame rate, crop, flip, transpose, convert pixels, stack or concatenate matching streams. Scaling covers nearest-neighbor and uniform bicubic reductions by integer factors from 2 to 12 on gray and planar YUV. Outputs include raw video, YUV4MPEG2, PGM/PPM, BMP and copied PNG packets.
* `null` decodes the requested media. `crc` and video `framecrc` compute Adler-32. FLAC checks frame CRCs and sample counts, without verifying the optional stream MD5.

Unsupported options, formats or timing, detected damage, existing destinations (even with `-y`), stdin, device and streaming inputs go to the original before visible output. This includes H.264, MP4, JPEG, audio resampling and PNG encoding. `BARE_ONLY=1` makes handoffs exit 125.

Frames are limited to 16 megapixels and 64 MiB. Output is staged in memory for stdout (128 MiB) or an unnamed file beside a new destination (1 GiB). A failure after writing starts can have different diagnostics.
