#!/usr/bin/env bash
# Shared environment for the real-application compatibility probe.
#
# The example compositor runs nested inside a real weston headless session and
# serves one X11 application in-process through libxserver.  Every client
# connection is recorded by xwire.py; compositor SIGUSR1 captures the rendered
# output through the normal scene render path.
set -euo pipefail

REPO=$(CDPATH= cd -- "$(dirname "${BASH_SOURCE[0]}")/../../../.." && pwd)
EXDIR="$REPO/example"
EVIDENCE="$REPO/docs/probes/real-app-compatibility"
WIDTH=${WIDTH:-1024}
HEIGHT=${HEIGHT:-768}
COOKIE=00112233445566778899aabbccddeeff
EXTENSIONS=${EXTENSIONS:-xc-misc,shape,render,xfixes-damage,present,xkb,randr,shm}
WLROOTS_PREFIX=${WLROOTS_PREFIX:-/home/tsic/wlroots-prefix}
export LD_LIBRARY_PATH="$WLROOTS_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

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
    limit=${3:-300}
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
    for candidate in $(seq 70 120); do
        if [ ! -e "/tmp/.X11-unix/X$candidate" ] && [ ! -e "/tmp/.X11-unix/X$candidate.lock" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

setup_work() {
    WORK="$EVIDENCE/apps/$1"
    rm -rf "$WORK"
    mkdir -p "$WORK/frames"
    RUNTIME=$(mktemp -d "${TMPDIR:-/tmp}/xsv-app-XXXXXX")
    chmod 700 "$RUNTIME"
    DISPLAY_NUM=$(free_display) || fail "no free /tmp/.X11-unix display"
    X_SOCKET="/tmp/.X11-unix/X$DISPLAY_NUM"
    : >"$WORK/trace.jsonl"
    pids=""
    trap cleanup EXIT INT TERM
    # Runtime facts are recorded next to the evidence, not only in the report.
    cat >"$WORK/session.txt" <<EOF
probe=$1
started_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)
kernel=$(uname -srm)
weston=$(weston --version 2>&1)
wlroots=$(PKG_CONFIG_PATH=$WLROOTS_PREFIX/lib/pkgconfig pkg-config --modversion wlroots-0.20)
compositor=$EXDIR/xsv-compositor
width=$WIDTH
height=$HEIGHT
extensions=$EXTENSIONS
cookie=$COOKIE
EOF
}

cleanup() {
    for pid in ${pids:-}; do
        kill "$pid" 2>/dev/null || true
    done
    wait 2>/dev/null || true
    [ -n "${RUNTIME:-}" ] && rm -rf "$RUNTIME"
    rm -f "${X_SOCKET:-}" "${PROXY_SOCKET:-}" "/tmp/.X11-unix/X${DISPLAY_NUM:-}.lock" \
          "/tmp/.X11-unix/X${PROXY_DISPLAY:-}.lock"
}

start_parent() {
    XDG_RUNTIME_DIR="$RUNTIME" weston --backend=headless-backend.so \
        --renderer=pixman --socket=parent-wayland \
        --width=$((WIDTH + 64)) --height=$((HEIGHT + 64)) \
        --no-config --idle-time=0 --log="$WORK/weston.log" &
    pids="$pids $!"
    for _ in $(seq 1 200); do [ -S "$RUNTIME/parent-wayland" ] && return 0; sleep 0.1; done
    fail "parent weston socket missing"
}

start_compositor() {
    WAYLAND_DISPLAY=parent-wayland WLR_RENDERER=pixman XDG_RUNTIME_DIR="$RUNTIME" \
        "$EXDIR/xsv-compositor" --socket=xsv-example --x11-socket="$X_SOCKET" \
        --cookie="$COOKIE" --trace="$WORK/trace.jsonl" --capture-dir="$WORK/frames" \
        --width="$WIDTH" --height="$HEIGHT" --extensions="$EXTENSIONS" "$@" \
        >"$WORK/compositor.out" 2>"$WORK/compositor.err" &
    COMPOSITOR_PID=$!
    pids="$pids $COMPOSITOR_PID"
    wait_for_line "$WORK/compositor.out" '^READY'
}

# Xlib clients reach the server through the wire recorder; control tools
# (xdotool, xwininfo) use the compositor socket directly so the recorded
# client connection stays attributable to the application under test.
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
    xauth -f "$XAUTHORITY" add ":$PROXY_DISPLAY" MIT-MAGIC-COOKIE-1 "$COOKIE"
    xauth -f "$XAUTHORITY" add ":$DISPLAY_NUM" MIT-MAGIC-COOKIE-1 "$COOKIE"
}

record_extension_set() {
    DISPLAY=":$DISPLAY_NUM" xdpyinfo >"$WORK/xdpyinfo.txt" 2>&1 || true
}

direct() {
    env DISPLAY=":$DISPLAY_NUM" XAUTHORITY="$XAUTHORITY" "$@"
}

# Window tree through a short-lived direct connection.
record_windows() {
    direct xwininfo -root -tree >"$WORK/$1" 2>&1 || true
}

capture() {
    before=$(grep -c '"event":"capture"' "$WORK/trace.jsonl" 2>/dev/null || true)
    kill -USR1 "$COMPOSITOR_PID"
    for _ in $(seq 1 200); do
        after=$(grep -c '"event":"capture"' "$WORK/trace.jsonl" 2>/dev/null || true)
        [ "$after" -gt "$before" ] && break
        sleep 0.05
    done
    count=$(ls "$WORK/frames"/frame-*.ppm 2>/dev/null | wc -l)
    [ "$count" -ge 1 ] || fail "no frame captured"
    # The capture is written from the signal handler; wait for the file to stop
    # growing before copying it.
    last=-1
    for _ in $(seq 1 100); do
        now=$(stat -c %s "$WORK/frames/frame-$count.ppm" 2>/dev/null || echo -1)
        [ "$now" = "$last" ] && [ "$now" -gt 0 ] && break
        last=$now
        sleep 0.05
    done
    cp "$WORK/frames/frame-$count.ppm" "$WORK/$2.ppm"
}

# Run one application under the recorder and record its stdout, stderr, exit
# status and the window tree while it is live.
SPAWN_PID=
spawn() {
    "$@" >"$WORK/app.out" 2>"$WORK/app.err" &
    SPAWN_PID=$!
    pids="$pids $SPAWN_PID"
}

wait_app_exit() {
    limit=${1:-120}
    for _ in $(seq 1 "$limit"); do
        if ! kill -0 "$SPAWN_PID" 2>/dev/null; then
            set +e
            wait "$SPAWN_PID"
            APP_EXIT=$?
            set -e
            echo "$APP_EXIT" >"$WORK/app.exit"
            return 0
        fi
        sleep 0.1
    done
    return 1
}

stop_app() {
    if kill -0 "$SPAWN_PID" 2>/dev/null; then
        kill -TERM "$SPAWN_PID" 2>/dev/null || true
        if ! wait_app_exit 30; then
            kill -KILL "$SPAWN_PID" 2>/dev/null || true
            wait_app_exit 10 || true
        fi
    else
        wait_app_exit 5 || true
    fi
}

# Seat input travels the normal wlroots virtual-input path in the host
# session: the same path hardware input takes.
start_driver() {
    XDG_RUNTIME_DIR="$RUNTIME" WAYLAND_DISPLAY=xsv-example \
        "$EXDIR/input-driver" --script - --log "$WORK/driver.jsonl" \
        --extent "${WIDTH}x${HEIGHT}" \
        <"$1" >>"$WORK/driver.out" 2>&1 || true
}

# Interact through the host seat exactly like hardware: move over the client
# rectangle, click, and type one key.  The compositor routes it to the X seat
# only when an X surface is under the pointer.
attempt_input() {
    x=$1
    y=$2
    cat >"$WORK/input-script.txt" <<EOF
motion $x $y
sleep 200
button 1 press
button 1 release
sleep 200
key 38 press
key 38 release
sleep 300
EOF
    start_driver "$WORK/input-script.txt"
}

# The clipboard path is a normal X client asking the server for the CLIPBOARD
# selection.  A blocked conversion is evidence, not a harness failure.
attempt_clipboard() {
    set +e
    direct timeout 4 xclip -selection clipboard -o >"$WORK/clipboard.out" 2>"$WORK/clipboard.err"
    echo "exit=$?" >"$WORK/clipboard.exit"
    set -e
}

attempt_resize() {
    wid=$1
    width=$2
    height=$3
    direct xdotool windowsize "$wid" "$width" "$height" >"$WORK/resize.out" 2>&1 || true
    sleep 0.4
}

attempt_close() {
    wid=$1
    direct xdotool windowclose "$wid" >"$WORK/close.out" 2>&1 || true
}

# Record the wire errors, the captured frames and a compact summary.
finish_work() {
    grep -E '^[0-9]+ S [0-9]+ error ' "$WORK/wire.log" >"$WORK/errors.txt" 2>/dev/null || true
    echo "wire errors: $(wc -l <"$WORK/errors.txt" 2>/dev/null || echo 0)" >"$WORK/summary.txt"
    echo "x errors: $(grep -Ec 'X Error of failed request' "$WORK/app.err" 2>/dev/null || true)" >>"$WORK/summary.txt"
    if [ -f "$WORK/app.exit" ]; then
        echo "exit: $(cat "$WORK/app.exit")" >>"$WORK/summary.txt"
    else
        echo "exit: killed" >>"$WORK/summary.txt"
    fi
    # Convert captured frames to PNG so the evidence is viewable after publish.
    python3 - "$WORK" <<'PYEOF'
import glob, os, sys
from PIL import Image
work = sys.argv[1]
for path in sorted(glob.glob(os.path.join(work, "*.ppm"))):
    image = Image.open(path)
    image.save(os.path.splitext(path)[0] + ".png")
    os.unlink(path)
PYEOF
    rm -rf "$WORK/frames"
    for pid in ${pids:-}; do kill "$pid" 2>/dev/null || true; done
    wait 2>/dev/null || true
    rm -rf "$RUNTIME"
    rm -f "$X_SOCKET" "$PROXY_SOCKET"
}
