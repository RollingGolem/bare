#!/bin/bash
# Makes the tools the system's own on Fedora: a package that replaces the originals under the same names.
# Usage: package.sh            builds it
#        package.sh install    and installs it
#        package.sh undo       brings the originals back
set -euo pipefail
exec </dev/null
top=$(cd "$(dirname "$0")" && pwd); keep=${XDG_DATA_HOME:-$HOME/.local/share}/bare; whole="grep sed findutils ripgrep"
mkdir -p "$keep/gnu/docs"
if [ "${1-}" = undo ]; then
  # From the copies kept below, so that it works without a network. Until coreutils is back, ours stay under its names.
  sudo -n dnf do -y --allowerasing --action=remove bare --action=install "$keep"/gnu/*.rpm
  sudo -n dnf reinstall -y coreutils || sudo -n rpm -U --replacepkgs --oldpackage "$keep"/gnu/core/coreutils-*.rpm
  exit
fi
"$top/build.sh" -p all 2>&1 | tail -1
# The originals stay outside PATH, for tests and for going back.
for p in $whole; do
  ls "$keep/gnu/$p"-[0-9]*.x86_64.rpm >/dev/null 2>&1 || (cd "$keep/gnu"; dnf download -q -y --arch x86_64 "$p")
  (cd "$keep/gnu"; rpm2cpio "$(ls -t "$p"-[0-9]*.x86_64.rpm | head -1)" | cpio -idmu --quiet './usr/bin/*'; cd docs; rpm2cpio "$(ls -t ../"$p"-[0-9]*.x86_64.rpm | head -1)" | cpio -idmu --quiet './usr/share/man/man1/*' './usr/share/info/*' '*completions/*' '*site-functions/*')
done
(cd "$keep/gnu"; ls coreutils-[0-9]*.x86_64.rpm >/dev/null 2>&1 || { mkdir -p core; cd core; dnf download -q -y --arch x86_64 coreutils; rpm2cpio coreutils-[0-9]*.rpm | cpio -idmu --quiet ./usr/bin/cat ./usr/bin/du ./usr/bin/head ./usr/bin/tail ./usr/bin/ls; cp usr/bin/* ../usr/bin/; rm -r usr; })
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$top/Cargo.toml")
# Later builds must count as newer.
rpmbuild -bb --quiet --define "_topdir $keep/rpm" --define "top $top" --define "keep $keep" --define "version $version" --define "release $(date +%Y%m%d%H%M%S)" "$top/bare.spec"
rpm=$(ls -t "$keep/rpm/RPMS/x86_64/bare-$version"-*.rpm | head -1)
echo "built $rpm"
if [ "${1-}" = install ]; then sudo -n dnf install -y --allowerasing "$rpm" | tail -12; rpm -q bare; fi
