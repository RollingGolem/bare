#!/bin/sh
# Builds the tools into bin/: static, with no C library. Extra arguments go to cargo, such as `-p grep`.
# PROFILE=fast skips link-time optimization, for quick rebuilds while editing.
set -e
cd "$(dirname "$0")"
out=target/${PROFILE:=release}
RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pic -C relro-level=full -C force-unwind-tables=no -C link-arg=-nostartfiles -C link-arg=-nostdlib -C link-arg=-Wl,-T,$PWD/no-unwind.ld,-O1,--gc-sections,--no-eh-frame-hdr,--build-id=none,-z,relro,-z,now,-z,separate-code,-z,noexecstack,-z,text,-z,pack-relative-relocs,--no-dynamic-linker" \
  cargo build --profile "$PROFILE" --offline "$@"
case " $* " in *" --manifest-path "*) exit ;; esac # another project, built our way
mkdir -p bin
publish() {
  cp "$out/$1" "bin/.$1.$$"
  if [ "${2-}" = separate ]; then printf '\0bare/%s\0' "$1" >>"bin/.$1.$$"; fi
  if cmp -s "bin/.$1.$$" "bin/$1"; then rm "bin/.$1.$$"; else mv -f "bin/.$1.$$" "bin/$1"; fi
}
for t in agentsh bare tasks; do
  # A new file each time, so a running tool keeps its old one.
  [ -f $out/$t ] || continue
  cmp -s $out/$t bin/$t || publish "$t"
done
if [ -e bin/bare ]; then
  separate=$(bin/bare --list separate)
  for t in $separate; do [ ! -f "$out/$t" ] || publish "$t" separate; done
  tools=$(bin/bare --list shared)
  for t in $tools; do
    [ "bin/$t" -ef bin/bare ] || ln -sf bare "bin/$t"
  done
fi
