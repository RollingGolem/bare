# systemctl

Reads loaded units from the public local system or user bus. Handles common noninteractive `list-units`, `is-active` and `show` queries. Uses a single snapshot with activation disabled. Privileged requests, missing units, changes and properties that can trigger implicit loads go to the system program.

Run `python3 systemctl/test.py bin/systemctl /usr/libexec/bare/systemctl --bench` after installation with dbus-next, dbus-daemon and bubblewrap. Add `--system` to run with separate daemon and client UIDs in a subordinate ID range. Both modes use a private bus and synthetic units.
