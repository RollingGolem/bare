#!/usr/bin/bash
# Two synthetic Fedora 262 journals. Run with a private /run, /var/log, machine ID and boot ID.
set -eu
cd "$(dirname "$0")"
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
echo 11111111111111111111111111111111 >"$d/machine-id"
echo 22222222-2222-4222-8222-222222222222 >"$d/boot_id"
nice -n8 bwrap --unshare-all --new-session --die-with-parent --uid 1000 --gid 1000 \
    --clearenv --setenv PATH /usr/bin --setenv LC_ALL C.UTF-8 --setenv TZ America/Chicago \
    --ro-bind /usr /usr --symlink usr/lib64 /lib64 --symlink usr/lib /lib --symlink usr/bin /bin \
    --dev /dev --proc /proc --tmpfs /run --tmpfs /var/log --tmpfs /tmp --tmpfs /var/tmp \
    --ro-bind "$d/machine-id" /etc/machine-id --ro-bind "$d/boot_id" /proc/sys/kernel/random/boot_id \
    --ro-bind "${OURS:-../bin}/journalctl" /bare/journalctl --ro-bind journalctl.tar.gz /sample.tgz \
    --chdir /tmp -- /usr/bin/bash -eu <<'TEST'
root=/var/log/journal/$(cat /etc/machine-id)
mkdir -p "$root"
tar -xzf /sample.tgz -C "$root"
stock=/usr/bin/journalctl
if test -x /usr/libexec/bare/journalctl; then stock=/usr/libexec/bare/journalctl; fi
"$stock" --verify -q
check() {
    local a=0 b=0
    "$stock" "$@" </dev/null >out 2>err || a=$?
    BARE_ONLY=1 /bare/journalctl "$@" </dev/null >got 2>msg || b=$?
    test "$a" = "$b" && cmp out got && cmp err msg || { echo "mismatch $*"; exit 1; }
}
reject() {
    local b=0
    exec 3</sample.tgz
    BARE_ONLY=1 /bare/journalctl "$@" <&3 >got 2>msg || b=$?
    test "$b" = 125 && ! test -s got && test "$(cat msg)" = "/bare/journalctl: not done here" &&
        cmp -s /sample.tgz - <&3 || { echo "unsafe handoff $*"; exit 1; }
}
check --no-pager
check -k --since '2023-11-14 16:13:20' --until @1700000006 -o short-monotonic
check -t kernel --since '2023-11-14T16:13:21-06:00'
check --user -u alpha
check -u alpha -n 2 -o short-iso-precise --utc
check -n 5 -o cat
check -g 'alpha|kernel' -n2
check --grep absent
check -b -1
check --list-boots
check --disk-usage
reject --file=-
reject -o json
reject --follow
reject --grep='[[:digit:]]'
SYSTEMD_COLORS=1 reject -n1
SYSTEMD_PAGER=less reject -n1
chmod 000 "$root/system.journal"
reject -k
check --user -n1
chmod 640 "$root/system.journal"
reject -n1
truncate -s 1024 "$root/system.journal"
chmod 440 "$root/system.journal"
reject -n1
TEST
