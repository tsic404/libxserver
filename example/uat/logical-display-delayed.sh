#!/usr/bin/env sh
# X06 delayed presentation across A->B (C-X06-COMMIT): the host holds frames
# for a fixed delay.  A fullscreen frame still pending on A when A is removed
# must be discarded and returned as DROPPED, never attached to the new layout
# or settled as PRESENTED, while B's fresh frame still reaches the scene.
set -eu

. "$(dirname "$0")/lib.sh"

line_count() {
    if [ -f "$1" ]; then
        wc -l <"$1" | tr -d ' '
    else
        echo 0
    fi
}

wait_after() {
    file=$1
    pattern=$2
    after=$3
    limit=${4:-150}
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

client_cmd() {
    printf '%s\n' "$1" >&9
}

control_cmd() {
    printf '%s\n' "$1" >&7
}

client_last_color() {
    grep '"event":"painted"' "$WORK/client.jsonl" | tail -n 1 |
        sed -n 's/.*"color":"\([0-9a-f]*\)".*/\1/p'
}

check_center_color() {
    frame=$1
    x=$2
    y=$3
    color=$(client_last_color)
    [ -n "$color" ] || fail "the client logged no painted colour"
    "$EXDIR/ppm-check" "$frame" "$x" "$y" "$color" 4 ||
        fail "captured frame $frame does not show the client colour $color at $x,$y"
}

setup_work logical-display-delayed
say "X06 delayed display: nested ABI v2 host under weston $WORK"
[ -x "$EXDIR/xsv-compositor" ] || fail "build example/xsv-compositor first"
[ -x "$EXDIR/input-driver" ] || fail "build example/input-driver first"
[ -x "$EXDIR/ppm-check" ] || fail "build example/ppm-check first"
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
    echo "profiles=core_modern,xwm_icccm_ewmh,randr_logical"
    echo "present_delay_ms=1500"
    echo "width=$WIDTH height=$HEIGHT"
    echo "outputs=A:40(primary,0,0,600x600) B:41(secondary,600,0,424x600)"
    echo "wayland_socket=xsv-example"
    echo "x11_socket=$X_SOCKET"
    echo "entry=host authenticated X11 endpoint (MIT-MAGIC-COOKIE-1)"
    echo "user=$(id -un) uid=$(id -u)"
    ldd "$EXDIR/xsv-compositor" | grep libxserver || true
    sha256sum "$EXDIR/xsv-compositor" /usr/lib/libxserver.so 2>/dev/null ||
        true
} >"$WORK/config.txt"

start_parent
start_compositor --profiles=core_modern,xwm_icccm_ewmh,randr_logical \
    --control-fifo="$WORK/host-control.fifo" --present-delay-ms 1500
wait_for_line "$WORK/trace.jsonl" '"event":"ready".*"abi":2'
wait_for_line "$WORK/trace.jsonl" '"event":"host_xwm".*"role":"XWM"'
wait_for_line "$WORK/trace.jsonl" \
    '"event":"topology_changed".*"topology_generation":2'
[ -p "$WORK/host-control.fifo" ] || fail "host control FIFO was not created"
exec 7>"$WORK/host-control.fifo"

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

say "X06 delayed display: fullscreen on A, then remove A while the frame is held"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
client_cmd fullscreen
wait_after "$WORK/trace.jsonl" \
    '"event":"fullscreen_place","reason":"fullscreen_request".*"output_id":40,"x":0,"y":0,"width":600,"height":600,"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"configure_notify","x":0,"y":0,"width":600,"height":600' \
    "$before_client"
wait_after "$WORK/trace.jsonl" \
    '"event":"frame_held".*"width":600,"height":600' "$before_trace"
control_cmd remove-a
wait_after "$WORK/trace.jsonl" \
    '"event":"host_control","command":"remove-a".*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"topology_changed".*"topology_generation":3' "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"frame_done".*"outcome":"DROPPED".*"reason":"mapping_changed"' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"fullscreen_place","reason":"topology".*"output_id":41,"x":0,"y":0,"width":424,"height":600,"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"configure_notify","x":0,"y":0,"width":424,"height":600' \
    "$before_client"

say "X06 delayed display: B's fresh frame is still delivered"
wait_after "$WORK/trace.jsonl" \
    '"event":"frame_attach".*"width":424,"height":600.*"output_id":41' \
    "$before_trace" 250
wait_after "$WORK/client.jsonl" \
    '"event":"painted".*"width":424,"height":600' "$before_client"
sleep 0.3
frame_b=$(capture 1)
check_center_color "$frame_b" 212 300

stop_driver
client_cmd quit
exec 9>&-
wait "$client_pid" 2>/dev/null || true
wait_for_line "$WORK/client.jsonl" '"event":"closed"'
exec 7>&-
sleep 0.3
stop_compositor
[ ! -e "$WORK/host-control.fifo" ] ||
    fail "the host did not clean up the control FIFO it created"
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"

python3 "$EXDIR/uat/check-logical-delayed.py" \
    --trace "$WORK/trace.jsonl" \
    --client-log "$WORK/client.jsonl" \
    --frame "$frame_b"

say "X06 delayed display PASS (evidence: $WORK)"
