#!/usr/bin/env python3
"""Plays compositor for the real window: moves the mouse, types, and checks what happens. Usage: window.py TASKS [PICTURE.png]"""
import array, mmap, os, shutil, socket, struct, subprocess, sys, tempfile, time

d = tempfile.mkdtemp(prefix="tasks-test-")
os.mkdir(d + "/state")
srv = socket.socket(socket.AF_UNIX); srv.bind(d + "/wl"); srv.listen(1); srv.settimeout(5)
shutil.copy(os.path.realpath("/usr/libexec/bare/sleep" if os.path.exists("/usr/libexec/bare/sleep") else "/usr/bin/sleep"), d + "/zqdummy")
dummy = subprocess.Popen([d + "/zqdummy", "60"])
app = subprocess.Popen([sys.argv[1]], env={**os.environ, "XDG_RUNTIME_DIR": d, "WAYLAND_DISPLAY": "wl", "XDG_STATE_HOME": d + "/state"})
c, _ = srv.accept(); c.settimeout(0.02)
names = ["wl_compositor", "wl_shm", "xdg_wm_base", "wl_seat", "wp_viewporter", "wp_fractional_scale_manager_v1", "wp_cursor_shape_manager_v1", "org_kde_plasma_window_management"]
ids, buf, fds, last, pool, bufs, frames = {}, b"", [], None, None, {}, 0

def u(*v): return struct.pack(f"<{len(v)}I", *(x & 0xffffffff for x in v))
def s(t): b = t.encode() + b"\0"; return u(len(b)) + b + b"\0" * (-len(b) % 4)
def ev(o, op, b=b""): c.sendall(u(o, len(b) + 8 << 16 | op) + b)
def fix(v): return int(v * 256)
def pump(t=0.12):
    """Answers requests for a while."""
    global buf, last, pool, frames
    end = time.time() + t
    while time.time() < end:
        try: data, anc, _, _ = c.recvmsg(1 << 16, 1024)
        except TimeoutError: continue
        except ConnectionResetError: return
        if not data: return
        for _, _, a in anc: fds.extend(array.array("i", a[:len(a) // 4 * 4]))
        buf += data
        while len(buf) >= 8:
            o, h = struct.unpack_from("<II", buf); n, op = h >> 16, h & 0xffff
            if len(buf) < n: break
            b, buf = buf[8:n], buf[n:]
            w = struct.unpack(f"<{len(b) // 4}I", b)
            k = ids.get(o)
            if o == 1 and op == 1:
                for i, name in enumerate(names): ev(w[0], 0, u(i) + s(name) + u(20))
            elif o == 1: ev(w[0], 0, u(0)); ev(1, 1, u(w[0]))
            elif o == 2:
                ids[w[-1]] = names[w[0]]
                if names[w[0]] == "wl_seat": ev(w[-1], 0, u(3))
                if names[w[0]] == "org_kde_plasma_window_management": ev(w[-1], 4, u(9) + s("some-window"))
            elif k == "org_kde_plasma_window_management": ids[w[0]] = "window"; ev(w[0], 10, u(dummy.pid)); ev(w[0], 0, s("Dummy title"))
            elif k == "wl_compositor": ids[w[0]] = "surface"; ids["surface"] = w[0]
            elif k == "xdg_wm_base" and op == 2: ids[w[0]] = "shell"; ids["shell"] = w[0]
            elif k == "shell" and op == 1: ids["top"] = w[0]
            elif k == "wp_fractional_scale_manager_v1": ev(w[0], 0, u(180))
            elif k == "wl_seat": ids["pointer" if op == 0 else "keyboard"] = w[0]
            elif k == "wl_shm": ids[w[0]] = "pool"; pool = mmap.mmap(fds.pop(0), w[1])
            elif k == "pool" and op == 0: ids[w[0]] = "buffer"; bufs[w[0]] = w[1:4]
            elif k == "surface":
                if op == 1: last = w[0]
                if op == 3: ids["frame"] = w[0]
                if op == 6 and "frame" not in ids: ev(ids["top"], 0, u(1000, 680, 0)); ev(ids["shell"], 0, u(1))
                elif op == 6: frames += 1; f = ids.pop("frame"); ev(f, 0, u(0)); ev(1, 1, u(f)); ev(last, 0)
def move(x, y): ev(ids["pointer"], 2, u(0, fix(x), fix(y))); pump(0.03)
def button(on): ev(ids["pointer"], 3, u(1, 0, 272, on)); pump(0.05)
def key(k): ev(ids["keyboard"], 3, u(1, 0, k, 1)); ev(ids["keyboard"], 3, u(1, 0, k, 0)); pump(0.03)

failed = []
def check(what, ok): print("ok  " if ok else "FAIL", what); ok or failed.append(what)
try:
    pump(0.6)
    codes = {"d": 32, "m": 50, "q": 16, "u": 22, "y": 21, "z": 44}
    keymap = "xkb_keycodes {\n" + "".join(f"<K{v}> = {v + 8};\n" for v in codes.values()) + "};\nxkb_symbols {\n" + "".join(f"key <K{v}> {{ [ {k}, {k.upper()} ] }};\n" for k, v in codes.items()) + "};\0"
    f = tempfile.TemporaryFile(); f.write(keymap.encode()); f.flush()
    socket.send_fds(c, [u(ids["keyboard"], 16 << 16 | 0) + u(1, len(keymap))], [f.fileno()])
    ev(ids["pointer"], 0, u(1, ids["surface"], fix(300), fix(300))); pump()
    edge = 1000 - 12 - 92 - 92 - 86 - 58 - 86  # left of the Memory column
    move(edge, 147); button(1); move(edge - 40, 147); button(0)
    path = d + "/state/tasks"
    check("dragging a column edge resizes it and is remembered", os.path.exists(path) and open(path).read().split()[1] == "126")
    n = frames; pump(1.2); check("it redraws on its own", frames > n)
    move(300, 200); n = frames
    for x in range(301, 361, 3): move(x, 200)
    check(f"moving within a row redraws nothing ({frames - n} frames)", frames - n <= 2)
    for ch in "zqdummy": key(codes[ch])
    if len(sys.argv) > 2:
        import cv2, numpy as np
        at, w, h = bufs[last]
        cv2.imwrite(sys.argv[2], np.frombuffer(pool, np.uint8, w * h * 4, at).reshape(h, w, 4)[:, :, :3])
    key(108); key(108); key(111); pump(0.2)
    check("typing a name finds a process and Delete ends it", dummy.poll() is not None)
    for _ in range(3): key(1)
    t = time.time()
    while app.poll() is None and time.time() - t < 5: pump(0.02)
    check(f"Esc closes the window ({(time.time() - t) * 1000:.0f} ms)", app.poll() == 0)
finally:
    for p in (dummy, app):
        if p.poll() is None: p.kill()
    shutil.rmtree(d)
sys.exit(bool(failed))
