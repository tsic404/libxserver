#!/usr/bin/env bash
# X.Org tool rows: xclock 1.2.1, xcalc 1.1.3, xlogo 1.0.7.
#
# Each application gets one isolated nested session.  The application connects
# through the wire recorder; control tools use the compositor socket directly.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"

run_row() {
    name=$1
    binary=$2
    package=$3
    geometry=$4
    shift 4
    say "$name: isolated session"
    setup_work "$name"
    {
        echo "app=$name"
        echo "version=$("$binary" -version 2>&1 | head -1)"
        echo "package=$(pacman -Q "$package" 2>/dev/null || echo unknown)"
        echo "command=$binary $* -geometry $geometry"
        echo "extensions=$EXTENSIONS"
    } >"$WORK/app-meta.txt"
    start_parent
    start_compositor
    start_wire
    record_extension_set

    spawn "$binary" "$@" -geometry "$geometry"
    upsert=0
    for _ in $(seq 1 50); do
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
        capture 1 before-exit || true
        attempt_input 160 160
        wid=$(grep -m1 '^0 C [0-9]* op8 ' "$WORK/wire.log" | sed 's/.*hex=//' | cut -c9-16 || true)
        if [ -n "$wid" ]; then
            printf 'map-window-id=0x%s\n' "$wid" >>"$WORK/app-meta.txt"
            attempt_resize "0x$wid" 500 400
            capture 2 after-resize || true
        fi
    else
        echo "no surface was mapped before exit" >"$WORK/no-surface.txt"
    fi
    wait_app_exit 50 || true
    sleep 0.3
    if [ "$upsert" = 1 ]; then
        capture 3 after-exit || true
    fi
    record_windows xwininfo-final.txt
    attempt_clipboard
    finish_work
    say "$name: exit $(cat "$WORK/app.exit" 2>/dev/null || echo killed)"
    tail -4 "$WORK/app.err" 2>/dev/null || true
}

run_row xclock "$(command -v xclock)" xorg-xclock 300x300+10+10
run_row xcalc "$(command -v xcalc)" xorg-xcalc 400x400+10+10
run_row xlogo "$(command -v xlogo)" xorg-xlogo 300x300+10+10
say "xorg rows complete"
