#!/bin/bash
# package.sh [install | undo] on Fedora. The cached RPMs make undo work offline.
set -euo pipefail
exec </dev/null
top=$(cd "$(dirname "$0")" && pwd)
keep=${XDG_DATA_HOME:-$HOME/.local/share}/bare
gnu=$keep/gnu
mkdir -p "$gnu"/{docs,core}
core=$(rpm -q --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}' coreutils)
if [[ ${1-} == undo ]]; then
  legacy=0
  if [[ -L /usr/bin/cat && /usr/bin/cat -ef /usr/bin/bare ]]; then
    rpmkeys --checksig "$gnu/core/$core.rpm"
    legacy=1
  fi
  sudo -n dnf --disablerepo='*' do -y --allowerasing --action=remove bare --action=install "$gnu"/*.rpm
  if ((legacy)); then sudo -n rpm -U --replacepkgs "$gnu/core/$core.rpm"; fi
  exit
fi
"$top/build.sh" -p all 2>&1 | tail -1
system=$("$top/bin/bare" --list system | tr '\n' ' ')
# Keep the distribution's binaries for differential tests, including the five displaced by older releases.
cd "$gnu"
for p in grep sed findutils ripgrep; do
  compgen -G "$p-[0-9]*.x86_64.rpm" >/dev/null || dnf download -q -y --arch x86_64 "$p"
  source_rpm=$(ls -t "$p"-[0-9]*.x86_64.rpm | head -1)
  rpm2cpio "$source_rpm" | cpio -idmu --quiet './usr/bin/*'
  rpm2cpio "$source_rpm" | (cd docs; cpio -idmu --quiet './usr/share/man/man1/*' './usr/share/info/*' '*completions/*' '*site-functions/*')
done
[[ -f core/$core.rpm ]] || (cd core; dnf download -q -y "$core")
rpmkeys --checksig "core/$core.rpm"
rpm2cpio "core/$core.rpm" | cpio -idmu --quiet './usr/bin/*'
for package in gawk procps-ng diffutils which time; do
  for t in $("$top/bin/bare" --list "$package"); do
    f=/usr/bin/$t
    if [[ $f -ef /usr/bin/bare ]]; then f=/usr/libexec/bare/$t; fi
    if [[ -f $f ]]; then cp "$f" "usr/bin/$t"; fi
  done
done
if [[ -x usr/bin/gawk ]]; then ln -sfn gawk usr/bin/awk; fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$top/Cargo.toml")
release=$(date +%Y%m%d%H%M%S)
rpmbuild -bb --quiet --define "_topdir $keep/rpm" --define "top $top" --define "keep $keep" --define "version $version" --define "release $release" --define "system $system" "$top/bare.spec"
rpm=$keep/rpm/RPMS/x86_64/bare-$version-$release.x86_64.rpm
echo "built $rpm"
if [[ ${1-} == install ]]; then
  sudo -n dnf --disablerepo='*' install -y "$rpm"
  # Older bare packages replaced coreutils names without retaining the originals.
  if [[ -L /usr/bin/cat && /usr/bin/cat -ef /usr/bin/bare ]]; then
    sudo -n rpm -U --replacepkgs "core/$core.rpm"
  fi
  for t in $system; do
    if [[ -e /usr/bin/$t && ( -L /usr/bin/$t || ! /usr/bin/$t -ef /usr/bin/bare || ! -e /usr/libexec/bare/$t || /usr/libexec/bare/$t -ef /usr/bin/bare ) ]]; then
      echo "bare: failed to switch $t" >&2
      exit 1
    fi
  done
  rpm -q bare
fi
