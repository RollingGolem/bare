# The dispatcher supplies the command names for the payload and the system links.
Name: bare
Version: %{version}
Release: %{release}
Summary: Small static Linux command-line tools in Rust
License: MIT and GPL-3.0-or-later and GFDL-1.3-or-later
URL: https://github.com/RollingGolem/bare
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
for t in %{separate}; do install -Dm644 "%{top}/bin/$t" "%{buildroot}/usr/libexec/bare-tools/$t"; done
install -D -m644 %{top}/LICENSE %{buildroot}/usr/share/licenses/bare/LICENSE
mkdir -p %{buildroot}/etc/profile.d %{buildroot}/usr/libexec
echo "alias grep='grep --color=auto'" >%{buildroot}/etc/profile.d/colorgrep.sh
# The colour settings of zgrep and xzgrep ask this whether colour is wanted.
printf '#!/bin/sh\nexit 0\n' >%{buildroot}/usr/libexec/grepconf.sh
# The originals' manuals and completions.
cp -a %{docs}/. %{buildroot}/
cd %{buildroot}; find . ! -type d ! -path ./etc/\* ! -path ./usr/libexec/\* | sed 's/^\.//' >%{_builddir}/files

# Hard links keep /proc/self/exe and realpath meaningful. The marker identifies links
# to the previous build even after RPM has replaced /usr/bin/bare.
%define switch() %{expand:
local bin, dir = "/usr/bin/", "/usr/libexec/bare"
local exe, marker, tmp = bin .. "bare", dir .. "/.current", dir .. "/.next"
local current = posix.stat(exe)
local function same(a, b)
  return a and b and a.dev == b.dev and a.ino == b.ino
end
local function put(source, dest, link)
  os.remove(tmp)
  assert((link or posix.link)(source, tmp))
  assert(os.rename(tmp, dest))
  os.remove(tmp)
end
local action = "%{1}"
local tools, builds, separate = {}, {}, {}
for n in ("%{separate}"):gmatch("[^ ]+") do separate[n] = "/usr/libexec/bare-tools/" .. n end
if not posix.stat(dir) then assert(posix.mkdir(dir)) assert(posix.chmod(dir, 755)) end
local d = posix.stat(dir)
assert(d.type == "directory" and d.uid == 0 and not d.mode:sub(4):find("w"))
-- Interrupted upgrades can leave links to more than one previous build.
for _, n in ipairs(posix.dir(dir)) do
  if n == ".current" or n:sub(1,9) == ".pending-" then
    local p = dir .. "/" .. n
    builds[p] = posix.stat(p)
  end
end
local function mark(n)
  return string.char(0) .. "bare/" .. n .. string.char(0)
end
local function ours(s, p, n)
  if same(s, current) or posix.readlink(p) == "bare" then return true end
  for _, old in pairs(builds) do if same(s, old) then return true end end
  if s and s.type == "regular" and (separate[n] or posix.stat(dir .. "/" .. n)) then
    local tag = mark(n)
    if s.size >= #tag then
      local f = assert(io.open(p, "rb"))
      assert(f:seek("end", -#tag))
      local match = assert(f:read(#tag)) == tag
      f:close()
      if match then return "single" end
    end
  end
  return false
end
local function label(source, dest)
  if posix.stat("/sys/fs/selinux/enforce") then
    assert(rpm.execute("/usr/bin/chcon", "--reference=" .. source, dest))
  end
end
local function contents(p)
  local f = assert(io.open(p, "rb"))
  local bytes = assert(f:read("*a"))
  f:close()
  return bytes
end
-- Labels belong to inodes. Never relabel a hard link to the dispatcher.
local function publish(n, p, saved, previous)
  local bytes = contents(separate[n])
  assert(bytes:sub(-#mark(n)) == mark(n))
  if previous == "single" and contents(p) == bytes then return end
  os.remove(tmp)
  assert(not posix.stat(tmp))
  local f = assert(io.open(tmp, "wb"))
  assert(f:write(bytes))
  assert(f:close())
  assert(posix.chmod(tmp, 755))
  label(previous == "single" and p or saved, tmp)
  assert(os.rename(tmp, p))
end
for n in ("%{system}"):gmatch("[^ ]+") do tools[n] = true end
local pending
if action == "install" then
  assert(current)
  pending = dir .. "/.pending-" .. current.ino
  put(exe, pending)
  for n in pairs(tools) do
    local p, saved = bin .. n, dir .. "/" .. n
    local s = posix.stat(p)
    if s and (separate[n] or not same(s, current)) then
      local previous = ours(s, p, n)
      if n == "python3" then
        local t = posix.readlink(p)
        if t then put(bin .. t:match("[^/]+$"), saved, posix.symlink) end
      elseif s.type == "regular" and not previous then
        put(p, saved)
      end
      if (s.type == "regular" or previous or n == "python3") and posix.stat(saved) then
        if separate[n] then publish(n, p, saved, previous)
        else put(exe, p) end
      end
    end
  end
end
for _, n in ipairs(posix.dir(dir)) do
  if n:sub(1,1) ~= "." and (action ~= "install" or not tools[n]) then
    local p, saved = bin .. n, dir .. "/" .. n
    local s = posix.stat(p)
    local previous = action ~= "cleanup" and ours(s, p, n)
    if previous then
      if previous == "single" then label(p, saved) end
      if n == "python3" then put(posix.readlink(saved):match("[^/]+$"), p, posix.symlink)
      else put(saved, p) end
      os.remove(saved)
    elseif not s and tools[n] then os.remove(saved) end
  end
end
if action == "install" then put(exe, marker) os.remove(pending) end
if action ~= "cleanup" then
  for p in pairs(builds) do if p ~= marker or action == "remove" then os.remove(p) end end
end
if action == "remove" then posix.rmdir(dir) end
}

%posttrans -p <lua>
%switch install
%triggerin -p <lua> -- %{packages}
%switch install
%triggerpostun -p <lua> -- %{packages}
if tonumber(arg[3]) == 0 then
%switch cleanup
end
%preun -p <lua>
if tonumber(arg[2]) == 0 then
%switch remove
end

%files -f %{_builddir}/files
/usr/libexec/bare-tools
%attr(644,root,root) /etc/profile.d/colorgrep.sh
%attr(755,root,root) /usr/libexec/grepconf.sh
