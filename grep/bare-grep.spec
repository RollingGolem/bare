# Takes the place of Fedora's grep, under the same names.
Name: bare-grep
Version: %{version}
Release: %{release}
Summary: GNU grep's options and output, small, fast and without dependencies
License: MIT
URL: https://github.com/Skyway1111/bare
ExclusiveArch: x86_64
# The version it is compatible with. Obsoleting every version keeps updates from bringing grep back.
Provides: grep = 3.12-100, grep(x86-64) = 3.12-100
Obsoletes: grep < 100
%global debug_package %{nil}
%global __strip /usr/bin/true
%global _build_id_links none

%description
Our own grep. See the URL for how it differs from GNU grep.

%install
install -D %{top}/bin/grep %{buildroot}/usr/bin/grep
ln -s grep %{buildroot}/usr/bin/egrep
ln -s grep %{buildroot}/usr/bin/fgrep
install -D -m644 %{top}/LICENSE %{buildroot}/usr/share/licenses/bare-grep/LICENSE
mkdir -p %{buildroot}/etc/profile.d %{buildroot}/usr/libexec
echo "alias grep='grep --color=auto'" >%{buildroot}/etc/profile.d/colorgrep.sh
# The colour settings of zgrep and xzgrep ask this whether colour is wanted.
printf '#!/bin/sh\nexit 0\n' >%{buildroot}/usr/libexec/grepconf.sh

%files
%attr(755,root,root) /usr/bin/grep
/usr/bin/egrep
/usr/bin/fgrep
/usr/share/licenses/bare-grep
%attr(644,root,root) /etc/profile.d/colorgrep.sh
%attr(755,root,root) /usr/libexec/grepconf.sh
