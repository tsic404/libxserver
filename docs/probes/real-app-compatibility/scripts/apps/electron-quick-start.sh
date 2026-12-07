#!/usr/bin/env bash
# Electron row: electron-quick-start with electron@39.2.6 (npm lock) and the
# upstream main.js, on the X11 Ozone backend with the renderer GPU disabled.
# The Chromium sandbox is left enabled: no --no-sandbox and no SYS_ADMIN.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"

ELECTRON_ROOT=${ELECTRON_ROOT:-/home/tsic/src-dl/electron-quick-start}
ELECTRON=$ELECTRON_ROOT/node_modules/electron/dist/electron
WIDTH=1280
HEIGHT=1024
setup_work electron-quick-start
{
    echo "app=electron-quick-start"
    echo "version=$($ELECTRON --version 2>&1)"
    echo "source=github.com/electron/electron-quick-start main.js, electron@39.2.6"
    echo "command=$ELECTRON --ozone-platform=x11 --disable-gpu $ELECTRON_ROOT"
    echo "sandbox=enabled (no --no-sandbox)"
    echo "extensions=$EXTENSIONS"
} >"$WORK/app-meta.txt"
start_parent
start_compositor
start_wire
record_extension_set

spawn env ELECTRON_ENABLE_LOGGING=1 "$ELECTRON" \
    --ozone-platform=x11 --disable-gpu "$ELECTRON_ROOT"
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
    attempt_input 500 400
    wid=$(grep -m1 '^1 C [0-9]* op8 ' "$WORK/wire.log" | sed 's/.*hex=//' | cut -c9-16 || true)
    if [ -n "$wid" ]; then
        printf 'map-window-id=0x%s\n' "$wid" >>"$WORK/app-meta.txt"
        attempt_resize "0x$wid" 900 700
        capture 2 after-resize || true
    fi
else
    echo "no X surface was mapped before the client exited" >"$WORK/no-surface.txt"
    attempt_input 500 400
fi
attempt_clipboard
wait_app_exit 100 || stop_app
sleep 0.3
capture 3 final || true
record_windows xwininfo-final.txt
finish_work
say "electron: exit $(cat "$WORK/app.exit" 2>/dev/null || echo killed)"
tail -6 "$WORK/app.err" 2>/dev/null || true
