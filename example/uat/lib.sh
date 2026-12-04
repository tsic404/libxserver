#!/usr/bin/env sh
# Shared environment for the real-compositor UAT (TC-34, TC-35).
#
# The example compositor runs nested inside a real weston headless session:
# weston owns the outer display and Wayland socket, the example is a genuine
# Wayland client of it and serves X11 clients in-process through libxserver.
set -eu

EXDIR=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
REPO=$(CDPATH= cd -- "$EXDIR/.." && pwd)

WIDTH=1024
HEIGHT=600
COOKIE=00112233445566778899aabbccddeeff

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

say() {
    echo "== $*"
}

wait_for_line() {
    file=$1
    pattern=$2
    limit=${3:-120}
    count=0
    while [ "$count" -lt "$limit" ]; do
        if [ -f "$file" ] && grep -q -- "$pattern" "$file"; then
            return 0
        fi
        sleep 0.1
        count=$((count + 1))
    done
    fail "timed out waiting for '$pattern' in $file"
}

setup_work() {
    WORK="$EXDIR/build/$1"
    rm -rf "$WORK"
    mkdir -p "$WORK/frames"
    # Unix socket paths are capped at 108 bytes, so the session runtime lives
    # in a short /tmp directory while the evidence stays under example/build.
    RUNTIME=$(mktemp -d "${TMPDIR:-/tmp}/xsv-uat-XXXXXX")
    chmod 700 "$RUNTIME"
    X_SOCKET="$RUNTIME/X11"
    : >"$WORK/trace.jsonl"
    pids=""
    trap cleanup EXIT INT TERM
}

cleanup() {
    for pid in $pids; do
        kill "$pid" 2>/dev/null || true
    done
    wait 2>/dev/null || true
    [ -n "${RUNTIME:-}" ] && rm -rf "$RUNTIME"
}

start_parent() {
    command -v weston >/dev/null 2>&1 || fail "weston is required as the nested session parent"
    version=$(weston --version 2>&1 | awk '{print $NF}')
    [ "$version" = "15.0.1" ] || fail "expected weston 15.0.1, found $version"
    XDG_RUNTIME_DIR="$RUNTIME" weston --backend=headless-backend.so \
        --renderer=pixman --socket=parent-wayland \
        --width=$((WIDTH + 64)) --height=$((HEIGHT + 64)) \
        --no-config --idle-time=0 --log="$WORK/weston.log" &
    pids="$pids $!"
    count=0
    while [ ! -S "$RUNTIME/parent-wayland" ] && [ "$count" -lt 120 ]; do
        sleep 0.1
        count=$((count + 1))
    done
    [ -S "$RUNTIME/parent-wayland" ] || fail "parent weston socket missing"
}

start_compositor() {
    WAYLAND_DISPLAY=parent-wayland WLR_RENDERER=pixman XDG_RUNTIME_DIR="$RUNTIME" \
        "$EXDIR/xsv-compositor" --socket=xsv-example --x11-socket="$X_SOCKET" \
        --cookie="$COOKIE" --trace="$WORK/trace.jsonl" --capture-dir="$WORK/frames" \
        --width="$WIDTH" --height="$HEIGHT" --native-x=620 --native-y=90 "$@" \
        >"$WORK/compositor.out" 2>"$WORK/compositor.err" &
    compositor_pid=$!
    pids="$pids $compositor_pid"
    wait_for_line "$WORK/compositor.out" '^READY'
}

start_native() {
    XDG_RUNTIME_DIR="$RUNTIME" WAYLAND_DISPLAY=xsv-example \
        "$EXDIR/native-app" --log "$WORK/native.jsonl" \
        --exit-after-ms "${1:-15000}" >"$WORK/native.out" 2>&1 &
    native_pid=$!
    pids="$pids $native_pid"
    wait_for_line "$WORK/native.out" 'NATIVE_READY'
}

start_x11() {
    XDG_RUNTIME_DIR="$RUNTIME" "$EXDIR/x11-app" --socket "$X_SOCKET" --cookie "$COOKIE" \
        --log "$WORK/x11.jsonl" "$@" >"$WORK/x11.out" 2>&1 &
    x11_pid=$!
    pids="$pids $x11_pid"
}

start_driver() {
    rm -f "$WORK/driver.fifo"
    mkfifo "$WORK/driver.fifo"
    XDG_RUNTIME_DIR="$RUNTIME" WAYLAND_DISPLAY=xsv-example \
        "$EXDIR/input-driver" --script - \
        --log "$WORK/driver.jsonl" --extent "${WIDTH}x${HEIGHT}" \
        <"$WORK/driver.fifo" >>"$WORK/driver.out" 2>&1 &
    driver_pid=$!
    pids="$pids $driver_pid"
    exec 8>"$WORK/driver.fifo"
    wait_for_line "$WORK/driver.jsonl" '"event":"keyboard_ready"'
}

driver_send() {
    printf '%s\n' "$1" >&8
}

stop_driver() {
    driver_send quit
    exec 8>&-
    wait "$driver_pid" 2>/dev/null || true
}

capture() {
    path="$WORK/frames/frame-$1.ppm"
    kill -USR1 "$compositor_pid"
    count=0
    while [ ! -s "$path" ] && [ "$count" -lt 120 ]; do
        sleep 0.1
        count=$((count + 1))
    done
    [ -s "$path" ] || fail "capture $1 missing"
    echo "$path"
}

stop_compositor() {
    kill -TERM "$compositor_pid" 2>/dev/null || true
    count=0
    while kill -0 "$compositor_pid" 2>/dev/null && [ "$count" -lt 100 ]; do
        sleep 0.1
        count=$((count + 1))
    done
    wait "$compositor_pid" 2>/dev/null || true
}
