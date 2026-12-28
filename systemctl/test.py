"""python3 test.py NATIVE STOCK [--system] [--bench] with bwrap, dbus-daemon and python3-dbus-next."""
import asyncio, fnmatch, os, statistics, subprocess, sys, time
from pathlib import Path

# Only the two clients, synthetic manager, and a bus without any service directories share this /run.
if __name__ == "__main__":
    if len(sys.argv) < 3 or set(sys.argv[3:]) - {"--bench", "--system"} or os.getuid() == 0:
        sys.exit(__doc__)
    launch = ["bwrap", "--unshare-all"]
    if "--system" in sys.argv[3:]:
        # Map the mock daemon to root and give the clients another UID inside the namespace.
        launch = ["unshare", "--user", "--map-root-user", "--map-auto", "--", "bwrap",
                  "--unshare-pid", "--unshare-net", "--unshare-ipc", "--unshare-uts",
                  "--cap-add", "CAP_SETUID", "--cap-add", "CAP_SETGID",
                  "--perms", "0755", "--dir", "/native", "--perms", "0755", "--dir", "/stock"]
    os.execvp(launch[0], launch + ["--die-with-parent", "--new-session", "--clearenv",
        "--ro-bind", "/usr", "/usr", "--symlink", "usr/lib64", "/lib64", "--symlink", "usr/lib", "/lib",
        "--symlink", "usr/bin", "/bin", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/etc", "--tmpfs", "/run",
        "--ro-bind", os.path.abspath(sys.argv[1]), "/native/systemctl", "--ro-bind", os.path.abspath(sys.argv[2]), "/stock/systemctl",
        "--ro-bind", os.path.abspath(__file__), "/fixture.py", "--chdir", "/", "--setenv", "PATH", "/usr/bin",
        "/usr/bin/python3", "-B", "-c", "import fixture; fixture.run()", *sys.argv[3:]])

from dbus_next import Message, MessageType, Variant
from dbus_next.aio import MessageBus

SERVICE = "org.freedesktop.systemd1"
ROOT = "/org/freedesktop/systemd1"
PROPS = "org.freedesktop.DBus.Properties"
KEYS = ["Id", "Following", "Description", "LoadState", "ActiveState", "SubState"]
ROWS = []
for name, desc, active, sub in [
        ("timer.timer", "On a schedule", "active", "waiting"),
        ("web.service", "Web — worker", "active", "running"),
        ("old.service", "Stopped", "inactive", "dead"),
        ("bad.service", "Broke", "failed", "failed"),
        ("absent.service", "Missing", "inactive", "dead"),
        ("starting.service", "Transition", "activating", "start")]:
    job = active == "activating"
    ROWS.append([name, desc, "not-found" if name.startswith("absent.") else "loaded", active, sub, "",
                 ROOT + "/unit/" + name.replace(".", "_2e"), 7 if job else 0, "start" if job else "", ROOT + "/job/7" if job else "/"])
UNITS = {r[6]: {k: Variant("s", r[i]) for k, i in zip(KEYS, (0, 5, 1, 2, 3, 4))} for r in ROWS}
UNITS[ROOT] = {"SystemState": Variant("s", "degraded")}
system = "--system" in sys.argv
native = False
calls = 0

def handle(m):
    global calls
    if m.message_type != MessageType.METHOD_CALL:
        return
    calls += 1
    if native:
        assert m.flags.value == 2 and m.destination == SERVICE and m.path == ROOT
    if m.member == "ListUnitsByPatterns" and m.interface == SERVICE + ".Manager":
        states, patterns = m.body
        selected = [r for r in ROWS if (not states or set(states).intersection(r[2:5])) and
                    (not patterns or any(fnmatch.fnmatchcase(r[0], p) for p in patterns))]
        return Message.new_method_return(m, "a(ssssssouso)", [selected])
    assert m.interface == PROPS
    if m.member == "Get":
        return Message.new_method_return(m, "v", [UNITS[m.path][m.body[1]]])
    assert m.member == "GetAll" and not native
    return Message.new_method_return(m, "a{sv}", [UNITS[m.path]])

def compare():
    def query(exe, args):
        global native
        native = exe == "native"
        credentials = dict(user=1000, group=1000, extra_groups=[]) if system else {}
        mode = "--system" if system else "--user"
        r = subprocess.run(["/" + exe + "/systemctl", mode, *args.split()], capture_output=True,
                           stdin=subprocess.DEVNULL, timeout=4, **credentials)
        return r.returncode, r.stdout, r.stderr

    for args in ["is-active web", "is-active --quiet absent", "is-active old bad", "is-active old web bad",
                 "list-units --type=service --no-legend --no-pager", "list-units", "list-units --all --plain",
                 "list-units --state=inactive", "list-units --type=socket", "show -p ActiveState --value web",
                 "show -p SubState,Id,Description,LoadState old web", "show -P Id *.service", "show -P SystemState"]:
        expected = query("stock", args)
        assert expected[0] in (0, 3, 4) and not expected[2], (args, expected)
        before = calls
        assert query("native", args) == expected and calls == before + 1, args
        if "--bench" in sys.argv:
            times = {"native": [], "stock": []}
            for i in range(31):
                for exe in list(times)[::1 if i % 2 else -1]:
                    start = time.perf_counter_ns()
                    assert query(exe, args) == expected
                    times[exe].append((time.perf_counter_ns() - start) / 1e6)
            print(args, *(f"{k} best {min(v):.3f} ms, median {statistics.median(v):.3f} ms" for k, v in times.items()))
    for args in ["is-active web unresolved", "show -p Environment web", "show -p MainPID web", "status web",
                 "list-units --machine=x", "start web"]:
        before = calls
        code, out, err = query("native", args)
        assert code == 125 and not out and err.endswith(b": not done here\n"), args
        assert calls - before == int(args == "is-active web unresolved"), args
    print("systemctl fixture passed")

async def test(address):
    bus = await MessageBus(bus_address=address).connect()
    await bus.request_name(SERVICE)
    bus.add_message_handler(handle)
    await asyncio.to_thread(compare)
    bus.disconnect()

def run():
    uid = os.getuid()
    assert (uid == 0) == system and not os.listdir("/run") and Path("/fixture.py").samefile(__file__)
    Path("/etc/machine-id").write_text("ab" * 16 + "\n")
    if system:
        Path("/run/systemd/system").mkdir(parents=True)
        Path("/run/dbus").mkdir()
        os.environ["DBUS_SYSTEM_BUS_ADDRESS"] = address = "unix:path=/run/dbus/system_bus_socket"
        uid = 1000
    else:
        runtime = Path(f"/run/user/{uid}")
        runtime.mkdir(parents=True, mode=0o700)
        os.environ["DBUS_SESSION_BUS_ADDRESS"] = address = f"unix:path={runtime}/bus"
    Path("/etc/passwd").write_text(f"root:x:0:0:root:/run:/bin/false\ntest:x:{uid}:{uid}:test:/run:/bin/false\n")
    kind = "system" if system else "session"
    Path("/run/mock.conf").write_text(f"""<busconfig><type>{kind}</type><listen>{address}</listen>
      <auth>EXTERNAL</auth><policy context="default"><allow user="*"/><allow own="{SERVICE}"/>
      <allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>""")
    os.environ.update(BARE_ONLY="1", LC_ALL="C.UTF-8")
    with subprocess.Popen(["dbus-daemon", "--config-file=/run/mock.conf", "--nofork", "--nopidfile", "--print-address"],
                          stdout=subprocess.PIPE) as daemon:
        try:
            assert daemon.stdout.readline().startswith(address.encode())
            asyncio.run(test(address))
        finally:
            daemon.terminate()
