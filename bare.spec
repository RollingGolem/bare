# Takes the place of Fedora's grep, sed, findutils and ripgrep, of some programs of coreutils, and of git and python3, whose originals stay. Built by package.sh.
%global whole grep sed findutils ripgrep
%global part cat du head tail ls git python python3
Name: bare
Version: %{version}
Release: %{release}
Summary: grep, sed, find, xargs, rg, cat, du, head, tail, ls, python3 and git's reading commands in one small, fast program without dependencies
License: MIT and GPL-3.0-or-later and GFDL-1.3-or-later
URL: https://github.com/Skyway1111/bare
ExclusiveArch: x86_64
# The versions it is compatible with. Obsoleting every version keeps updates from bringing the originals back.
Provides: grep = 3.12-100, grep(x86-64) = 3.12-100, sed = 4.10-100, sed(x86-64) = 4.10-100, findutils = 1:4.11.0-100, findutils(x86-64) = 1:4.11.0-100, ripgrep = 15.2.0-100, ripgrep(x86-64) = 15.2.0-100
Provides: /bin/sed, /bin/find, /bin/grep
Obsoletes: grep < 100, sed < 100, findutils < 1:100, ripgrep < 100, bare-grep < 100
%global debug_package %{nil}
%global __strip /usr/bin/true
%global _build_id_links none
%global __os_install_post %{nil}

%description
See the URL for how the tools differ from the originals. Their manuals come from the original packages.

%install
install -D %{top}/bin/bare %{buildroot}/usr/bin/bare
for t in $(%{top}/bin/bare); do case " %{part} are is links names of or tools, " in *" $t "*) ;; *) [ -L %{top}/bin/$t ] && ln -s bare %{buildroot}/usr/bin/$t;; esac; done
install -D -m644 %{top}/LICENSE %{buildroot}/usr/share/licenses/bare/LICENSE
mkdir -p %{buildroot}/etc/profile.d %{buildroot}/usr/libexec
echo "alias grep='grep --color=auto'" >%{buildroot}/etc/profile.d/colorgrep.sh
# The colour settings of zgrep and xzgrep ask this whether colour is wanted.
printf '#!/bin/sh\nexit 0\n' >%{buildroot}/usr/libexec/grepconf.sh
# The originals' manuals and completions.
cp -a %{keep}/gnu/docs/. %{buildroot}/
cd %{buildroot}; find . ! -type d ! -path ./etc/\* ! -path ./usr/libexec/\* | sed 's/^\.//' >%{_builddir}/files

# coreutils keeps the rest of its programs; these are ours whenever it is installed or updated. In Lua, which needs none of them.
%global ours for _, n in ipairs({"cat", "du", "head", "tail", "ls"}) do local p = "/usr/bin/" .. n; if posix.readlink(p) ~= "bare" then os.remove(p .. ".bare"); posix.symlink("bare", p .. ".bare"); os.rename(p .. ".bare", p) end end
# The original git still does what ours doesn't, and moves out of its way. At no moment is there none.
%global move local g, o = "/usr/bin/git", "/usr/libexec/bare/git"; if posix.stat(g) and posix.readlink(g) ~= "bare" then posix.mkdir("/usr/libexec/bare"); os.remove(o .. ".new"); posix.link(g, o .. ".new"); os.rename(o .. ".new", o); os.remove(g .. ".bare"); posix.symlink("bare", g .. ".bare"); os.rename(g .. ".bare", g) end
# The same for Python, whose program is python3.15: python3 is a link to it, and becomes ours. Not by a link to `bare`, or whoever asks where that leads would find a program that isn't named after Python.
%global snake local g, o = "/usr/bin/python3", "/usr/libexec/bare/python3"; local t = posix.readlink(g); if t then posix.mkdir("/usr/libexec/bare"); os.remove(o .. ".new"); posix.symlink("/usr/bin/" .. t:match("[^/]*$"), o .. ".new"); os.rename(o .. ".new", o) end; if posix.readlink(o) and posix.stat(o) then os.remove(g .. ".bare"); posix.link("/usr/bin/bare", g .. ".bare"); os.rename(g .. ".bare", g); os.remove(g .. ".bare") end
%posttrans -p <lua>
%{ours}
%{move}
%{snake}
%triggerin -p <lua> -- python3
%{snake}
%triggerpostun -p <lua> -- python3
if tonumber(arg[3]) == 0 then os.remove("/usr/libexec/bare/python3") end
%triggerin -p <lua> -- git-core
%{move}
%triggerpostun -p <lua> -- git-core
if tonumber(arg[3]) == 0 then os.remove("/usr/libexec/bare/git") end
%triggerin -p <lua> -- coreutils
%{ours}
%preun -p <lua>
-- When this package goes, they stay until coreutils is installed again.
if tonumber(arg[2]) == 0 then
  local g, o = "/usr/bin/git", "/usr/libexec/bare/git"
  if posix.readlink(g) == "bare" and posix.stat(o) then os.rename(o, g) end
  g, o = "/usr/bin/python3", "/usr/libexec/bare/python3"
  if posix.readlink(o) then posix.symlink(posix.readlink(o):match("[^/]*$"), g .. ".bare"); os.rename(g .. ".bare", g); os.remove(o) end
  posix.rmdir("/usr/libexec/bare")
  local f = io.open("/usr/bin/bare", "rb"); local t = f:read("*a"); f:close()
  for _, n in ipairs({"cat", "du", "head", "tail", "ls"}) do
    local p = "/usr/bin/" .. n
    if posix.readlink(p) == "bare" then local o = io.open(p .. ".bare", "wb"); o:write(t); o:close(); posix.chmod(p .. ".bare", "rwxr-xr-x"); os.rename(p .. ".bare", p) end
  end
end

%files -f %{_builddir}/files
%attr(644,root,root) /etc/profile.d/colorgrep.sh
%attr(755,root,root) /usr/libexec/grepconf.sh
