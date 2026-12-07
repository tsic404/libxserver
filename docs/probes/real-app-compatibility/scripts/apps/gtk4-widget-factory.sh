#!/usr/bin/env bash
# GTK4 row: gtk4-widget-factory 4.20.3 (built from the gtk-4.20.3 release
# tarball with -Dbuild-demos=true; not the packaged gtk4-demos).
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"

GTK=${GTK4_PREFIX:-/home/tsic/apps/gtk4-4.20.3}
setup_work gtk4-widget-factory
{
    echo "app=gtk4-widget-factory"
    echo "version=$("$GTK/bin/gtk4-widget-factory" --version 2>&1 | head -1)"
    echo "source=download.gnome.org gtk-4.20.3, -Dbuild-demos=true"
    echo "command=$GTK/bin/gtk4-widget-factory"
    echo "extensions=$EXTENSIONS"
} >"$WORK/app-meta.txt"
start_parent
start_compositor
start_wire
record_extension_set

spawn env GDK_BACKEND=x11 LD_LIBRARY_PATH="$GTK/lib" \
    XDG_DATA_DIRS="$GTK/share:/usr/share" "$GTK/bin/gtk4-widget-factory"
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
    fi
else
    echo "no X surface was mapped before the client stopped" >"$WORK/no-surface.txt"
    attempt_input 320 240
fi
attempt_clipboard
wait_app_exit 40 || stop_app
sleep 0.2
capture 2 final || true
record_windows xwininfo-final.txt
finish_work
say "gtk4-widget-factory: exit $(cat "$WORK/app.exit" 2>/dev/null || echo killed)"
tail -6 "$WORK/app.err" 2>/dev/null || true
