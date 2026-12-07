#!/usr/bin/env bash
# Qt rows.  Each application gets one isolated nested session.
#
# Usage: qt.sh NAME PREFIX BINARY [ARGS...]
#
# NAME is the evidence directory; PREFIX is the source-built Qt tree whose
# lib/ and plugins/ are used; BINARY is the example executable.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"

NAME=$1
PREFIX=$2
BINARY=$3
shift 3
setup_work "$NAME"
{
    echo "app=$NAME"
    echo "qt=$PREFIX"
    echo "binary=$BINARY"
    echo "command=$BINARY $*"
    echo "extensions=$EXTENSIONS"
    "$PREFIX/bin/qmake" -v 2>/dev/null | head -2 || true
    echo "qt-version=$(basename "$PREFIX")"
} >"$WORK/app-meta.txt"
start_parent
start_compositor
start_wire
record_extension_set

spawn env QT_QPA_PLATFORM=xcb LD_LIBRARY_PATH="$PREFIX/lib" "$BINARY" "$@"
upsert=0
for _ in $(seq 1 80); do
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
    echo "no X surface was mapped; the client stayed alive without a window" >"$WORK/no-surface.txt"
    capture 1 no-surface || true
    attempt_input 320 240
fi
attempt_clipboard
if [ "$upsert" = 1 ]; then
    attempt_close "0x$wid"
fi
wait_app_exit 30 || stop_app
sleep 0.2
capture 3 final || true
record_windows xwininfo-final.txt
finish_work
say "$NAME: exit $(cat "$WORK/app.exit" 2>/dev/null || echo killed)"
tail -6 "$WORK/app.err" 2>/dev/null || true
