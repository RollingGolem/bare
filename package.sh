#!/bin/bash
# Makes one of the tools the system's own on Fedora: a package that replaces the original under the same name.
# Usage: package.sh TOOL [install]     Undo: sudo dnf swap --allowerasing bare-TOOL TOOL
set -euo pipefail
exec </dev/null
top=$(cd "$(dirname "$0")" && pwd); tool=$1; keep=${XDG_DATA_HOME:-$HOME/.local/share}/bare
"$top/build.sh" -p "$tool" 2>&1 | tail -1
# The original stays outside PATH, for tests and for going back.
if rpm -q "$tool" >/dev/null 2>&1; then
  mkdir -p "$keep/gnu"
  (cd "$keep/gnu"; ls "$tool"-*.rpm >/dev/null 2>&1 || dnf download -q -y "$tool"; rpm2cpio "$(ls "$tool"-*.rpm | tail -1)" | cpio -idmu --quiet "./usr/bin/$tool")
fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$top/$tool/Cargo.toml")
# Later builds must count as newer.
rpmbuild -bb --quiet --define "_topdir $keep/rpm" --define "top $top" --define "version $version" --define "release $(date +%Y%m%d%H%M%S)" "$top/$tool/bare-$tool.spec"
rpm=$(ls -t "$keep/rpm/RPMS/x86_64/bare-$tool"-*.rpm | head -1)
echo "built $rpm"
if [ "${2-}" = install ]; then sudo -n dnf install -y --allowerasing "$rpm" | tail -12; rpm -q "bare-$tool"; fi
