# The dispatcher supplies the command names for the payload and the system links.
Name: bare
Version: %{version}
Release: %{release}
Summary: Small static Linux command-line tools in one Rust executable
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
for t in $(%{top}/bin/bare --list bundled); do ln -s bare "%{buildroot}/usr/bin/$t"; done
install -D -m644 %{top}/LICENSE %{buildroot}/usr/share/licenses/bare/LICENSE
mkdir -p %{buildroot}/etc/profile.d %{buildroot}/usr/libexec
echo "alias grep='grep --color=auto'" >%{buildroot}/etc/profile.d/colorgrep.sh
# The colour settings of zgrep and xzgrep ask this whether colour is wanted.
printf '#!/bin/sh\nexit 0\n' >%{buildroot}/usr/libexec/grepconf.sh
# The originals' manuals and completions.
cp -a %{keep}/gnu/docs/. %{buildroot}/
cd %{buildroot}; find . ! -type d ! -path ./etc/\* ! -path ./usr/libexec/\* | sed 's/^\.//' >%{_builddir}/files

# Hard links keep /proc/self/exe and realpath meaningful. The marker identifies links
# to the previous build even after RPM has replaced /usr/bin/bare.
%define switch() %{expand:
local bin, dir = "/usr/bin/", "/usr/libexec/bare"
local exe, marker, tmp = bin .. "bare", dir .. "/.current", dir .. "/.next"
local current, previous = posix.stat(exe), posix.stat(marker)
local function same(a, b)
  return a and b and a.dev == b.dev and a.ino == b.ino
end
local function put(source, dest, link)
  os.remove(tmp)
  assert((link or posix.link)(source, tmp))
  assert(os.rename(tmp, dest))
  os.remove(tmp)
end
local function ours(s, p)
  return same(s, previous) or same(s, current) or posix.readlink(p) == "bare"
end
local action = "%{1}"
local tools = {}
if not posix.stat(dir) then assert(posix.mkdir(dir)) end
assert(posix.stat(dir).type == "directory")
for n in ("%{system}"):gmatch("[^ ]+") do tools[n] = true end
if action == "install" then
  assert(current)
  for n in pairs(tools) do
    local p, saved = bin .. n, dir .. "/" .. n
    local s = posix.stat(p)
    if s and not same(s, current) then
      if n == "python3" then
        local t = posix.readlink(p)
        if t then put(bin .. t:match("[^/]+$"), saved, posix.symlink) end
      elseif s.type == "regular" and not same(s, previous) then
        put(p, saved)
      end
      if (s.type == "regular" or ours(s, p) or n == "python3") and posix.stat(saved) then put(exe, p) end
    end
  end
end
for _, n in ipairs(posix.dir(dir)) do
  if n:sub(1,1) ~= "." and (action ~= "install" or not tools[n]) then
    local p, saved = bin .. n, dir .. "/" .. n
    local s = posix.stat(p)
    if action ~= "cleanup" and ours(s, p) then
      if n == "python3" then put(posix.readlink(saved):match("[^/]+$"), p, posix.symlink)
      else put(saved, p) end
      os.remove(saved)
    elseif not s and tools[n] then os.remove(saved) end
  end
end
if action == "install" then put(exe, marker)
elseif action == "remove" then os.remove(marker) posix.rmdir(dir) end
}

%posttrans -p <lua>
%switch install
%triggerin -p <lua> -- coreutils, diffutils, gawk, procps-ng, git-core, python3, which, time
%switch install
%triggerpostun -p <lua> -- coreutils, diffutils, gawk, procps-ng, git-core, python3, which, time
if tonumber(arg[3]) == 0 then
%switch cleanup
end
%preun -p <lua>
if tonumber(arg[2]) == 0 then
%switch remove
end

%files -f %{_builddir}/files
%attr(644,root,root) /etc/profile.d/colorgrep.sh
%attr(755,root,root) /usr/libexec/grepconf.sh
