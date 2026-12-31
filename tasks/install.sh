#!/bin/sh
# install.sh [undo]          the task manager, for this user
# install.sh firefox [undo]  names Firefox's processes by their tabs, from its next start (asks for sudo)
set -e
cd "$(dirname "$0")"
bin=$HOME/.local/bin/tasks entry=$HOME/.local/share/applications/tasks.desktop etc=/etc/firefox
case "$*" in
  "") mkdir -p "${bin%/*}" "${entry%/*}"
    # A new file, so a running window keeps its old one.
    cp ../bin/tasks "$bin.new"; mv -f "$bin.new" "$bin"
    sed "s|@BIN@|$bin|" tasks.desktop >"$entry" ;;
  undo) rm -f "$bin" "$entry" ;;
  firefox)
    for f in "$etc"/pref/*.js; do
      if [ "$f" != $etc/pref/tasks.js ] && grep -qs general.config "$f"; then echo "$f already sets a Firefox config" >&2; exit 1; fi
    done
    sudo install -Dm644 firefox.cfg $etc/tasks.cfg
    printf 'pref("general.config.%s);\n' 'filename", "tasks.cfg"' 'obscure_value", 0' 'sandbox_enabled", false' | sudo tee $etc/pref/tasks.js >/dev/null ;;
  "firefox undo") sudo rm -f $etc/tasks.cfg $etc/pref/tasks.js ;;
  *) sed -n '2,3s/^# //p' "$0" >&2; exit 2 ;;
esac
if command -v kbuildsycoca6 >/dev/null; then kbuildsycoca6 >/dev/null 2>&1; fi
