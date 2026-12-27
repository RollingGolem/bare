#!/bin/bash
# Differential regression test: every case in cases.txt (separated by %% lines) runs under agentsh and report-bash.
# Compares stdout, exit status, whether stderr is empty, and the sorted failure reports. Usage: REF=path/to/report-bash tests/run.sh [case-number]
here=$(cd "$(dirname "$0")" && pwd)
export REF=${REF:-$here/../../../shell/bash/report-bash} NEW=$here/../../bin/agentsh
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
awk -v d="$tmp" 'BEGIN { n = 1 } /^%%$/ { n++; next } { print > sprintf("%s/%03d.case", d, n) }' "$here/cases.txt"
one() {
  local c=$1 k s
  for k in ref new; do
    [ $k = ref ] && s=$REF || s=$NEW
    mkdir -p "$c.$k/w"; ln -s "$s" "$c.$k/bash"
    (cd "$c.$k/w" && HOME=$PWD SHELL_REPORT=$c.$k/rep timeout 10 "$c.$k/bash" -c "$(<"$c")" >"$c.$k/out" 2>"$c.$k/err" </dev/null; echo "status $?" >>"$c.$k/out")
    [ -s "$c.$k/err" ] && echo "stderr" >>"$c.$k/out"
    [ -f "$c.$k/rep" ] && sort "$c.$k/rep" | sed 's/ *$//' >>"$c.$k/out"
    sed -i "s#$c.$k#D#g" "$c.$k/out"
  done
  cmp -s "$c.ref/out" "$c.new/out" && return
  echo "FAIL $(basename "$c" .case)"; diff "$c.ref/out" "$c.new/out" | head -20
}
export -f one
ls "$tmp"/*"${1:+$(printf %03d "$1")}".case | xargs -P 4 -I{} "${BASH:-bash}" -c 'one {}' >"$tmp/log" 2>&1
cat "$tmp/log"
echo "$(ls "$tmp"/*.case | wc -l) cases, $(grep -c '^FAIL' "$tmp/log") differ"
