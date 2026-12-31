# tasks

A task manager that shows what is using the PC, by app. For Wayland, best on KDE.

```sh
../build.sh -p tasks && ./install.sh   # ./install.sh undo
./install.sh firefox                   # tabs by name, after Firefox restarts; ./install.sh firefox undo
tasks                                  # the window; --list prints the same table
```

- **Type** to search names, and command lines when no name fits. **Arrows** move and open, **Delete** ends, **Esc** clears, then closes.
- Click a tile or a column to sort. Sorted by disk, click a drive to see only its traffic. Drag column edges to resize.
- **End** asks politely. If that does nothing for 2.5 seconds, it becomes **Force end**.
- **no window** marks an app you started that is running without one.

## Where the numbers come from

| | Source |
|---|---|
| App | Its systemd units. A unit with processes started from another app belongs to that app |
| CPU, app memory, app disk | The unit's cgroup: memory counts once (anonymous, shared and swapped), and helpers that already exited count |
| Process memory | Its own and swapped memory. What an app shares has its own row |
| Disk | Writes count when they reach the drive |
| Network | TCP, per app, from `sock_diag` |
| GPU | One NVIDIA card, from its [kernel driver](../files/src/nvidia/rm.rs) |
| Tabs | [firefox.cfg](firefox.cfg), only while the window is open. Private windows are only called that |

**Not shown:** UDP by app, which includes HTTP/3 video (the Network tile has all traffic), other GPUs, and the disk use of system services (`?`), unless systemd has `DefaultIOAccounting=yes`. GPU time counts graphics and compute, not video decoding.

One look takes about 8 ms, a redraw at 1.5 scale about 4 ms. Open, it uses about 2% of one core and 14 to 24 MB, depending on the size of the window.

`tests/window.py ../bin/tasks` plays compositor for the real window. `tasks --picture [KEY | X,Y]...` prints it as a PPM image.
