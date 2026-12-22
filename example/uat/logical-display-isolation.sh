#!/usr/bin/env sh
# Logical-display isolation regression: the new fullscreen policy belongs to the
# randr_logical profile only.  With xwm_icccm_ewmh alone, an X11
# fullscreen request is still resolved as a window request, but must not hide
# the host frame/close chrome or relocate the window.
set -eu

. "$(dirname "$0")/lib.sh"

client_cmd() {
    printf '%s\n' "$1" >&9
}

setup_work logical-display-isolation
say "isolation: v2 host with xwm_icccm_ewmh under weston $WORK"
[ -x "$EXDIR/xsv-compositor" ] || fail "build example/xsv-compositor first"
[ -x "$EXDIR/input-driver" ] || fail "build example/input-driver first"
pkg-config --exists x11 && pkg-config --exists xrandr &&
    pkg-config --exists xinerama ||
    fail "libX11, libXrandr and libXinerama development files are required"

CLIENT_BIN="$EXDIR/build/logical-display-client"
mkdir -p "$EXDIR/build"
cc -Wall -Wextra -Wno-unused-parameter -o "$CLIENT_BIN" \
    "$EXDIR/uat/clients/logical-display-client.c" \
    $(pkg-config --cflags --libs x11 xrandr xinerama) ||
    fail "cannot build logical-display-client"

{
    echo "profiles=core_modern,xwm_icccm_ewmh"
    echo "width=$WIDTH height=$HEIGHT"
    echo "wayland_socket=xsv-example"
    echo "x11_socket=$X_SOCKET"
    echo "entry=host authenticated X11 endpoint (MIT-MAGIC-COOKIE-1)"
    echo "user=$(id -un) uid=$(id -u)"
} >"$WORK/config.txt"

start_parent
start_compositor --profiles=core_modern,xwm_icccm_ewmh
wait_for_line "$WORK/trace.jsonl" '"event":"ready".*"abi":2'
wait_for_line "$WORK/trace.jsonl" '"event":"host_xwm".*"role":"XWM"'

start_driver
start_wire

mkfifo "$WORK/client-commands.fifo"
DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" "$CLIENT_BIN" \
    --log "$WORK/client.jsonl" --x 100 --y 100 --width 200 --height 150 \
    <"$WORK/client-commands.fifo" >"$WORK/client.out" \
    2>"$WORK/client.err" &
client_pid=$!
pids="$pids $client_pid"
exec 9>"$WORK/client-commands.fifo"
wait_for_line "$WORK/client.jsonl" '"event":"connected"'
wait_for_line "$WORK/client.jsonl" '"event":"mapped"'
wait_for_line "$WORK/client.jsonl" '"event":"painted"'
wait_for_line "$WORK/trace.jsonl" '"event":"frame_attach"'
sleep 0.3
frame_before=$(capture 1)

say "isolation: fullscreen request must not invoke the logical display policy"
before_client=$(tail -n 1 "$WORK/client.jsonl" >/dev/null 2>&1; wc -l <"$WORK/client.jsonl" | tr -d ' ')
client_cmd fullscreen
wait_after_line() {
    file=$1
    pattern=$2
    after=$3
    limit=${4:-120}
    count=0
    while [ "$count" -lt "$limit" ]; do
        if [ -f "$file" ] &&
            tail -n +"$((after + 1))" "$file" | grep -q -- "$pattern"; then
            return 0
        fi
        sleep 0.1
        count=$((count + 1))
    done
    fail "timed out waiting for '$pattern' in $file after line $after"
}
wait_after_line "$WORK/client.jsonl" \
    '"event":"fullscreen_request","action":1,"sent":true' "$before_client"
wait_after_line "$WORK/trace.jsonl" \
    '"event":"window_request".*"request_kind":3,"requested_state":1,"state_mask":1' 0
wait_after_line "$WORK/trace.jsonl" \
    '"event":"window_decision".*"decision":"ACCEPT".*"status":"OK"' 0
sleep 0.5
frame_after=$(capture 2)

stop_driver
client_cmd quit
exec 9>&-
wait "$client_pid" 2>/dev/null || true
wait_for_line "$WORK/client.jsonl" '"event":"closed"'
sleep 0.3
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"

python3 "$EXDIR/uat/check-logical-isolation.py" \
    --trace "$WORK/trace.jsonl" \
    --client-log "$WORK/client.jsonl" \
    --before-frame "$frame_before" \
    --after-frame "$frame_after"

say "isolation PASS (evidence: $WORK)"
