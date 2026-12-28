#!/bin/bash
# Compare dimensions, canvas offsets, depth and pixels independently of PNG compression.
set -eu
cd "$(dirname "$0")/.."
ours=${OURS:-$PWD/bin}
stock=${ORIG:-$HOME/.local/share/bare/gnu/usr/bin}
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
cp tests/gradient.png "$d/a.png"
cd "$d"
export HOME=$d XDG_CONFIG_HOME=$d LC_ALL=C
check() {
    local cmd=$1
    shift
    "$stock/$cmd" "$@" ref.png >ref.out 2>ref.err
    BARE_ONLY=1 "$ours/$cmd" "$@" new.png >new.out 2>new.err
    cmp new.out ref.out
    cmp new.err ref.err
    for f in new ref; do
        "$stock/identify" -format '%G %g %z' "$f.png" >"$f.header"
        "$stock/magick" "$f.png" -depth 16 RGBA:- >"$f.raw"
    done
    cmp new.header ref.header
    cmp new.raw ref.raw
    rm new.png ref.png
}
check convert a.png -crop 320x180+10+10 +repage
check magick a.png -crop 110x150+72+17
check magick a.png -resize 320x180
check magick a.png a.png +append -strip
check montage a.png a.png -tile 2x1 -geometry 128x128+1+1
for q in 50 83 92 100; do
    "$stock/magick" a.png -quality "$q" ref.jpg
    BARE_ONLY=1 "$ours/magick" a.png -quality "$q" "new$q.jpg"
    cmp "new$q.jpg" ref.jpg
done
for op in '-ping' '+ping'; do
    "$stock/identify" "$op" -format '%m %G %g %z' a.png >ref
    BARE_ONLY=1 "$ours/identify" "$op" -format '%m %G %g %z' a.png >new
    cmp new ref
done
