#!/bin/bash
# package.sh [install | undo] on Fedora. The cached RPMs make undo work offline.
set -euo pipefail
exec </dev/null
case ${1-} in ""|install|undo) ;; *) echo "usage: package.sh [install | undo]" >&2; exit 2;; esac
top=$(cd "$(dirname "$0")" && pwd)
keep=${XDG_DATA_HOME:-$HOME/.local/share}/bare
gnu=$keep/gnu
mkdir -p "$gnu"/{usr/bin,core}
core=$(rpm -q --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}' coreutils)
cd "$gnu"
verify() {
  rpmkeys --checksig "$1"
  [[ $(rpm -qp --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}.rpm' "$1") == "${1##*/}" ]]
}
originals=()
for p in grep sed findutils ripgrep; do
  source_rpm=
  for file in "$p"-[0-9]*.x86_64.rpm; do
    if [[ -f $file && $file -nt $source_rpm ]]; then source_rpm=$file; fi
  done
  if [[ ! $source_rpm && ${1-} != undo ]]; then
    dnf download -q -y --arch x86_64 "$p"
    files=("$p"-[0-9]*.x86_64.rpm)
    source_rpm=${files[0]}
  fi
  verify "${source_rpm:?missing cached $p RPM}"
  originals+=("$gnu/$source_rpm")
done
if [[ ${1-} == undo ]]; then
  legacy=0
  if [[ -L /usr/bin/cat && /usr/bin/cat -ef /usr/bin/bare ]]; then
    verify "core/$core.rpm"
    legacy=1
  fi
  sudo -n dnf --disablerepo='*' do -y --allowerasing --action=remove bare --action=install "${originals[@]}"
  if ((legacy)); then sudo -n rpm -U --replacepkgs "$gnu/core/$core.rpm"; fi
  exit
fi
"$top/build.sh" -p all 2>&1 | tail -1
system=$("$top/bin/bare" --list system | tr '\n' ' ')
separate=$("$top/bin/bare" --list separate | tr '\n' ' ')
packages=$("$top/bin/bare" --list packages | paste -sd,)
# Keep the distribution's binaries for differential tests, including the five displaced by older releases.
[[ -f core/$core.rpm ]] || (cd core; dnf download -q -y "$core")
verify "core/$core.rpm"
stage=$(mktemp -d "$gnu/build.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
cd "$stage"
mkdir docs
for source_rpm in "${originals[@]}"; do
  rpm2cpio "$source_rpm" | cpio -idmu --quiet './usr/bin/*'
  rpm2cpio "$source_rpm" | (cd docs; cpio -idmu --quiet './usr/share/man/man1/*' './usr/share/info/*' '*completions/*' '*site-functions/*')
done
rpm2cpio "$gnu/core/$core.rpm" | cpio -idmu --quiet './usr/bin/*'
for t in $system; do
  [[ -f usr/bin/$t || $t == git || $t == python3 ]] && continue
  f=/usr/bin/$t
  if [[ -f /usr/libexec/bare/$t ]]; then f=/usr/libexec/bare/$t; fi
  if [[ -f $f ]]; then cp "$f" "usr/bin/$t"; fi
done
for t in $("$top/bin/bare" --list alias); do
  [[ -L /usr/bin/$t ]] || continue
  dest=$(readlink "/usr/bin/$t")
  if [[ -x usr/bin/${dest##*/} ]]; then ln -sf "${dest##*/}" "usr/bin/$t"; fi
done
mv -f usr/bin/* "$gnu/usr/bin/"
cd "$gnu"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$top/Cargo.toml")
release=$(date +%Y%m%d%H%M%S)
rpmbuild -bb --quiet --define "_topdir $keep/rpm" --define "top $top" --define "docs $stage/docs" --define "version $version" --define "release $release" --define "system $system" --define "separate $separate" --define "packages $packages" "$top/bare.spec"
rpm=$keep/rpm/RPMS/x86_64/bare-$version-$release.x86_64.rpm
echo "built $rpm"
if [[ ${1-} == install ]]; then
  sudo -n dnf --disablerepo='*' install -y "$rpm"
  # Older bare packages replaced coreutils names without retaining the originals.
  if [[ -L /usr/bin/cat && /usr/bin/cat -ef /usr/bin/bare ]]; then
    sudo -n rpm -U --replacepkgs "core/$core.rpm"
  fi
  for t in $system; do
    [[ -e /usr/bin/$t ]] || continue
    if [[ -L /usr/bin/$t || ! -x /usr/bin/$t || ! -x /usr/libexec/bare/$t || /usr/libexec/bare/$t -ef /usr/bin/bare ||
          " $separate" != *" $t "* && ! /usr/bin/$t -ef /usr/bin/bare ]]; then
      echo "bare: failed to switch $t" >&2
      exit 1
    fi
  done
  for t in $separate; do
    [[ -e /usr/bin/$t ]] || continue
    cmp "/usr/bin/$t" "$top/bin/$t"
    if [[ -e /sys/fs/selinux/enforce ]]; then matchpathcon -V "/usr/bin/$t"; fi
  done
  rpm -q bare
fi
