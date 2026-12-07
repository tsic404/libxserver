#!/usr/bin/env bash
# GTK3 row: Mousepad 0.6.5 (gitlab.xfce.org/apps/mousepad, tag mousepad-0.6.5).
#
# GtkApplication registers on the session bus before it shows a window, so the
# row runs under a private dbus-run-session as a normal desktop application
# would.  The X11 toolkits still connect through the wire recorder.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"

MOUSEPAD=${MOUSEPAD_PREFIX:-/home/tsic/apps/mousepad-0.6.5}
setup_work mousepad
{
    echo "app=Mousepad"
    echo "version=$("$MOUSEPAD/bin/mousepad" --version 2>&1 | head -1)"
    echo "source=gitlab.xfce.org/apps/mousepad tag mousepad-0.6.5, built with meson"
    echo "build=meson setup build -Dprefix=$MOUSEPAD -Dgtksourceview4=enabled -Dgspell-plugin=enabled"
    echo "command=dbus-run-session -- $MOUSEPAD/bin/mousepad"
    echo "extensions=$EXTENSIONS"
} >"$WORK/app-meta.txt"
start_parent
start_compositor
start_wire
record_extension_set

spawn env GDK_BACKEND=x11 LD_LIBRARY_PATH="$MOUSEPAD/lib" \
    XDG_DATA_DIRS="$MOUSEPAD/share:/usr/share" \
    dbus-run-session -- "$MOUSEPAD/bin/mousepad"
upsert=0
for _ in $(seq 1 100); do
    if grep -q '"event":"upsert"' "$WORK/trace.jsonl" 2>/dev/null; then
        upsert=1
        break
    fi
    if ! kill -0 "$SPAWN_PID" 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if [ "$upsert" = 1 ]; then
    record_windows xwininfo-1.txt
    capture 1 first-frame || true
    attempt_input 320 240
    wid=$(grep -m1 '^1 C [0-9]* op8 ' "$WORK/wire.log" | sed 's/.*hex=//' | cut -c9-16 || true)
    if [ -n "$wid" ]; then
        printf 'map-window-id=0x%s\n' "$wid" >>"$WORK/app-meta.txt"
        attempt_resize "0x$wid" 500 400
        capture 2 after-resize || true
    fi
else
    echo "no X surface was mapped before the client stopped" >"$WORK/no-surface.txt"
    attempt_input 320 240
fi
attempt_clipboard
if [ "$upsert" = 1 ]; then
    attempt_close "0x$wid"
fi
wait_app_exit 60 || stop_app
sleep 0.2
capture 3 final || true
record_windows xwininfo-final.txt
finish_work
say "mousepad: exit $(cat "$WORK/app.exit" 2>/dev/null || echo killed)"
tail -6 "$WORK/app.err" 2>/dev/null || true
