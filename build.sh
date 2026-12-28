#!/bin/sh
# Builds the tools into bin/: static, with no C library. Extra arguments go to cargo, such as `-p grep`.
cd "$(dirname "$0")" || exit 1
RUSTFLAGS="-A linker_messages -C target-feature=+crt-static -C relocation-model=static -C force-unwind-tables=no -C link-arg=-nostartfiles -C link-arg=-nostdlib -C link-arg=-Wl,-T,$PWD/no-unwind.ld,-O1,--gc-sections,--no-eh-frame-hdr,--build-id=none,-z,norelro,-z,noseparate-code" \
  cargo build --release --offline "$@" || exit 1
mkdir -p bin
for t in agentsh bare; do
  # A new file each time, so a running tool keeps its old one.
  [ -f target/release/$t ] || continue
  cmp -s target/release/$t bin/$t || { cp target/release/$t bin/.$t && mv -f bin/.$t bin/$t; }
done
# The tools are links to one program.
if [ -e bin/bare ]; then
  tools=$(bin/bare --list) || exit 1
  for t in $tools; do [ "bin/$t" -ef bin/bare ] || ln -sf bare "bin/$t" || exit 1; done
fi
