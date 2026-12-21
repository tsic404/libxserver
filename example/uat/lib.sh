#!/usr/bin/env sh
# Shared environment for the real-compositor UAT (G4, G9, G11, G12).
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

free_display() {
    for candidate in $(seq 70 99); do
        if [ ! -e "/tmp/.X11-unix/X$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

setup_work() {
    WORK="$EXDIR/build/$1"
    rm -rf "$WORK"
    mkdir -p "$WORK/frames"
    # Unix socket paths are capped at 108 bytes, so the session runtime lives
    # in a short /tmp directory while the evidence stays under example/build.
    RUNTIME=$(mktemp -d "${TMPDIR:-/tmp}/xsv-uat-XXXXXX")
    chmod 700 "$RUNTIME"
    # The compositor listens on a display-named socket; unmodified Xlib
    # clients reach it through the wire recorder (start_wire).
    DISPLAY_NUM=$(free_display) || fail "no free /tmp/.X11-unix display"
    X_SOCKET="/tmp/.X11-unix/X$DISPLAY_NUM"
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
    rm -f "${X_SOCKET:-}" "${PROXY_SOCKET:-}"
}

# End one compositor profile before starting another in the same script.
end_session() {
    for pid in $pids; do
        kill "$pid" 2>/dev/null || true
    done
    wait 2>/dev/null || true
    rm -rf "${RUNTIME:-}"
    rm -f "${X_SOCKET:-}" "${PROXY_SOCKET:-}"
    pids=""
    RUNTIME=""
    PROXY_SOCKET=""
}

# Expose the compositor's X11 socket through the wire recorder and point the
# unmodified clients at it.  Evidence: $WORK/wire.log.
start_wire() {
    PROXY_DISPLAY=$(free_display) || fail "no free display for the wire recorder"
    PROXY_SOCKET="/tmp/.X11-unix/X$PROXY_DISPLAY"
    python3 "$EXDIR/uat/xwire.py" --listen "$PROXY_SOCKET" \
        --connect "$X_SOCKET" --log "$WORK/wire.log" \
        >"$WORK/xwire.out" 2>&1 &
    pids="$pids $!"
    wait_for_line "$WORK/wire.log" '^ready'
    XAUTHORITY="$WORK/xauthority"
    DISPLAY=":$PROXY_DISPLAY"
    export DISPLAY XAUTHORITY
    xauth -f "$XAUTHORITY" add ":$PROXY_DISPLAY" MIT-MAGIC-COOKIE-1 "$COOKIE" 2>/dev/null
}

has_extension() {
    DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" xdpyinfo | grep -q "  $1\$"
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
        --width="$WIDTH" --height="$HEIGHT" --native-x=620 --native-y=90 \
        --test-input "$@" \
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

# A native toplevel with explicit size, colour or move behaviour (X04
# transparency: the blue background and the covering window).
start_native_window() {
    START_LOG=$1
    START_MS=$2
    shift 2
    XDG_RUNTIME_DIR="$RUNTIME" WAYLAND_DISPLAY=xsv-example \
        "$EXDIR/native-app" --log "$WORK/$START_LOG.jsonl" \
        --exit-after-ms "$START_MS" "$@" >"$WORK/$START_LOG.out" 2>&1 &
    native_pid=$!
    pids="$pids $native_pid"
    wait_for_line "$WORK/$START_LOG.jsonl" '"event":"configure"'
}

start_x11() {
    XDG_RUNTIME_DIR="$RUNTIME" "$EXDIR/x11-app" --socket "$X_SOCKET" --cookie "$COOKIE" \
        --log "$WORK/x11.jsonl" "$@" >"$WORK/x11.out" 2>&1 &
    x11_pid=$!
    pids="$pids $x11_pid"
}

# A second X11 connection with its own log (the X04 replacement window).
start_x11_log() {
    START_LOG=$1
    shift
    XDG_RUNTIME_DIR="$RUNTIME" "$EXDIR/x11-app" --socket "$X_SOCKET" \
        --cookie "$COOKIE" --log "$WORK/$START_LOG.jsonl" "$@" \
        >"$WORK/$START_LOG.out" 2>&1 &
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

# Build the real Xlib probes on demand; they are UAT-only binaries and never
# part of `make all`, so hosts without GTK3 still build the compositor.
build_probes() {
    PROBE_BIN="$EXDIR/build/probes"
    mkdir -p "$PROBE_BIN"
    pkg-config --exists gtk+-3.0 || fail "GTK3 development files are required for the G9 probes"
    pkg-config --exists cairo-xlib || fail "cairo-xlib development files are required for the G12 probes"
    cc -Wall -Wextra -Wno-unused-parameter $(pkg-config --cflags gtk+-3.0) \
        -o "$PROBE_BIN/gtk-probe" "$EXDIR/uat/clients/gtk-probe.c" \
        $(pkg-config --libs gtk+-3.0) || fail "cannot build gtk-probe"
    cc -Wall -Wextra -o "$PROBE_BIN/cairo-probe" "$EXDIR/uat/clients/cairo-probe.c" \
        $(pkg-config --cflags --libs cairo-xlib) || fail "cannot build cairo-probe"
    pkg-config --exists xext || fail "libXext development files are required for the SHAPE probe"
    cc -Wall -Wextra -o "$PROBE_BIN/shape-inspect" "$EXDIR/uat/clients/shape-inspect.c" \
        $(pkg-config --cflags --libs xext x11) || fail "cannot build shape-inspect"
    for module in xfixes xdamage xpresent; do
        pkg-config --exists "$module" ||
            fail "lib$module development files are required for the Present probe"
    done
    cc -Wall -Wextra -o "$PROBE_BIN/present-probe" "$EXDIR/uat/clients/present-probe.c" \
        $(pkg-config --cflags --libs x11 xext xfixes xdamage xpresent) ||
        fail "cannot build present-probe"
}

start_gtk_probe() {
    GDK_BACKEND=x11 DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" \
        "$PROBE_BIN/gtk-probe" --log "$WORK/gtk.jsonl" \
        --exit-after-ms "${1:-20000}" >"$WORK/gtk.out" 2>&1 &
    probe_pid=$!
    pids="$pids $probe_pid"
    wait_for_line "$WORK/gtk.jsonl" '"event":"mapped"'
}

start_cairo_probe() {
    DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" "$PROBE_BIN/cairo-probe" \
        --log "$WORK/cairo.jsonl" "$@" >"$WORK/cairo.out" 2>&1 &
    probe_pid=$!
    pids="$pids $probe_pid"
    wait_for_line "$WORK/cairo.jsonl" '"event":"drew"'
}

stop_probe() {
    kill -TERM "$probe_pid" 2>/dev/null || true
    wait "$probe_pid" 2>/dev/null || true
    wait_for_line "$WORK/trace.jsonl" '"event":"destroy"'
}

wire_check() {
    python3 "$EXDIR/uat/check-wire.py" "$@" --wire "$WORK/wire.log" ||
        fail "wire check '$1' failed"
}
