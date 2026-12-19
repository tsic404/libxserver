#!/usr/bin/env sh
# X06 logical display UAT (SCN-X06): a real nested ABI v2 host exposes two
# logical outputs, accepts or rejects client primary changes, migrates and
# restores a fullscreen X11 window without reconnecting the client.
set -eu

. "$(dirname "$0")/lib.sh"

line_count() {
    if [ -f "$1" ]; then
        wc -l <"$1" | tr -d ' '
    else
        echo 0
    fi
}

count_matches() {
    if [ -f "$1" ]; then
        grep -c -- "$2" "$1" || true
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

setup_work logical-display
say "X06 logical display: nested ABI v2 host under weston $WORK"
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
    --control-fifo="$WORK/host-control.fifo"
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

say "X06 logical display: query both outputs and move the window across them"
client_cmd query
wait_for_line "$WORK/client.jsonl" '"event":"query","seq":1'
control_cmd status
wait_for_line "$WORK/trace.jsonl" \
    '"event":"host_control","command":"status".*"status":"OK"'

before=$(line_count "$WORK/trace.jsonl")
client_cmd "move 640 100"
wait_after "$WORK/trace.jsonl" '"event":"upsert".*"x":640,"y":100' "$before"
wait_for_line "$WORK/client.jsonl" \
    '"event":"configure_notify","x":640,"y":100'
client_cmd query
wait_for_line "$WORK/client.jsonl" '"event":"query","seq":2'

before=$(line_count "$WORK/trace.jsonl")
client_cmd "move 100 100"
wait_after "$WORK/trace.jsonl" '"event":"upsert".*"x":100,"y":100' "$before"
wait_for_line "$WORK/client.jsonl" \
    '"event":"configure_notify","x":100,"y":100'
client_cmd query
wait_for_line "$WORK/client.jsonl" '"event":"query","seq":3'

say "X06 logical display: reject keeps the committed layout"
topology_before=$(count_matches "$WORK/trace.jsonl" '"event":"topology_changed"')
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd reject-next
wait_after "$WORK/trace.jsonl" \
    '"event":"host_control","command":"reject-next"' "$before_trace"
client_cmd "request-primary b"
wait_after "$WORK/trace.jsonl" \
    '"event":"display_config_request"' "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"display_config_decision".*"decision":"REJECT".*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"primary_request","which":"b".*"error":10' "$before_client"
client_cmd query
wait_for_line "$WORK/client.jsonl" '"event":"query","seq":4'
topology_after_reject=$(count_matches "$WORK/trace.jsonl" \
    '"event":"topology_changed"')
[ "$topology_after_reject" = "$topology_before" ] ||
    fail "a rejected primary change committed a topology"

say "X06 logical display: accept switches primary, host restores A"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
client_cmd "request-primary b"
wait_after "$WORK/trace.jsonl" \
    '"event":"display_config_request"' "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"display_config_decision".*"decision":"ACCEPT".*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"topology_changed".*"topology_generation":3' "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"primary_request","which":"b".*"error":0' "$before_client"
client_cmd query
wait_for_line "$WORK/client.jsonl" '"event":"query","seq":5'

before_trace=$(line_count "$WORK/trace.jsonl")
control_cmd primary-a
wait_after "$WORK/trace.jsonl" \
    '"event":"host_control","command":"primary-a".*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"topology_changed".*"topology_generation":4' "$before_trace"
client_cmd query
wait_for_line "$WORK/client.jsonl" '"event":"query","seq":6'

say "X06 logical display: fullscreen on A"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
client_cmd fullscreen
wait_after "$WORK/client.jsonl" \
    '"event":"fullscreen_request","action":1,"sent":true' "$before_client"
wait_after "$WORK/trace.jsonl" \
    '"event":"window_request".*"request_kind":3,"requested_state":1,"state_mask":1' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"window_decision".*"decision":"ACCEPT".*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"fullscreen_place","reason":"fullscreen_request".*"output_id":40,"x":0,"y":0,"width":600,"height":600,"status":"OK"' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"fullscreen_policy".*"desired":true' "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"configure_notify","x":0,"y":0,"width":600,"height":600' \
    "$before_client"
wait_after "$WORK/trace.jsonl" \
    '"event":"frame_attach".*"width":600,"height":600' "$before_trace"
sleep 0.4
frame_a=$(capture 1)
check_center_color "$frame_a" 300 300

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "motion 300 300"
driver_send "button 1 press"
driver_send "button 1 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"route".*"action":3.*"status":"OK"' "$before_trace"
wait_after "$WORK/client.jsonl" '"event":"input","kind":"button"' \
    "$before_client"

say "X06 logical display: primary-only change keeps the fullscreen window on A"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
client_cmd "request-primary b"
wait_after "$WORK/trace.jsonl" \
    '"event":"display_config_request"' "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"display_config_decision".*"decision":"ACCEPT".*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"topology_changed".*"topology_generation":5' "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"primary_request","which":"b".*"error":0' "$before_client"
sleep 0.3
if tail -n +"$((before_trace + 1))" "$WORK/trace.jsonl" |
    grep -q '"event":"fullscreen_place"'; then
    fail "a primary-only change re-placed the fullscreen window"
fi
client_cmd query
wait_for_line "$WORK/client.jsonl" '"event":"query","seq":7'

say "X06 logical display: removing A migrates fullscreen to B"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd remove-a
wait_after "$WORK/trace.jsonl" \
    '"event":"host_control","command":"remove-a".*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"topology_changed".*"topology_generation":6' "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"fullscreen_place","reason":"topology".*"output_id":41,"x":0,"y":0,"width":424,"height":600,"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"configure_notify","x":0,"y":0,"width":424,"height":600' \
    "$before_client"
wait_after "$WORK/trace.jsonl" \
    '"event":"frame_attach".*"width":424,"height":600' "$before_trace"
sleep 0.3

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "motion 100 300"
driver_send "button 1 press"
driver_send "button 1 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"route".*"action":3.*"status":"OK"' "$before_trace"
wait_after "$WORK/client.jsonl" '"event":"input","kind":"button"' \
    "$before_client"
wait_after "$WORK/trace.jsonl" \
    '"event":"frame_attach".*"width":424,"height":600' "$before_trace"
sleep 0.4
frame_b=$(capture 2)
check_center_color "$frame_b" 212 300

say "X06 logical display: B is the only output and both extensions agree"
client_cmd query
wait_for_line "$WORK/client.jsonl" '"event":"query","seq":8'

say "X06 logical display: removing B preserves root and mapping, stops input and presentation"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd remove-b
wait_after "$WORK/trace.jsonl" \
    '"event":"host_control","command":"remove-b".*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"topology_changed".*"topology_generation":7' "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"frame_done".*"outcome":"DROPPED"' "$before_trace"
client_cmd query
wait_for_line "$WORK/client.jsonl" '"event":"query","seq":9'

inputs_before=$(count_matches "$WORK/client.jsonl" '"event":"input"')
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "motion 200 300"
driver_send "button 1 press"
driver_send "button 1 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"route".*"action":3.*"status":"BUSY"' "$before_trace"
sleep 0.5
inputs_after=$(count_matches "$WORK/client.jsonl" '"event":"input"')
[ "$inputs_after" = "$inputs_before" ] ||
    fail "input was delivered while no logical output was active"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
client_cmd redraw
wait_after "$WORK/client.jsonl" '"event":"painted","gen":' "$before_client"
wait_after "$WORK/trace.jsonl" \
    '"event":"frame_done".*"outcome":"DROPPED".*"reason":"no_active_output"' \
    "$before_trace"
sleep 0.3
frame_none=$(capture 3)
"$EXDIR/ppm-check" "$frame_none" 200 300 000000 4 ||
    fail "a stale client frame remained presented with no active output"

say "X06 logical display: restoring A re-fullscreens the same window"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd restore-a
wait_after "$WORK/trace.jsonl" \
    '"event":"host_control","command":"restore-a".*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"topology_changed".*"topology_generation":8' "$before_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"fullscreen_place","reason":"topology".*"output_id":40,"x":0,"y":0,"width":600,"height":600,"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"configure_notify","x":0,"y":0,"width":600,"height":600' \
    "$before_client"
wait_after "$WORK/trace.jsonl" \
    '"event":"frame_attach".*"width":600,"height":600' "$before_trace"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "motion 300 300"
driver_send "button 1 press"
driver_send "button 1 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"route".*"action":3.*"status":"OK"' "$before_trace"
wait_after "$WORK/client.jsonl" '"event":"input","kind":"button"' \
    "$before_client"
wait_after "$WORK/trace.jsonl" \
    '"event":"frame_attach".*"width":600,"height":600' "$before_trace"
sleep 0.4
frame_restored=$(capture 4)
check_center_color "$frame_restored" 300 300
client_cmd query
wait_for_line "$WORK/client.jsonl" '"event":"query","seq":10'

stop_driver
client_cmd quit
exec 9>&-
wait "$client_pid" 2>/dev/null || true
wait_for_line "$WORK/client.jsonl" '"event":"closed"'
exec 7>&-
sleep 0.3
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"

python3 "$EXDIR/uat/check-logical-display.py" \
    --trace "$WORK/trace.jsonl" \
    --client-log "$WORK/client.jsonl" \
    --wire-log "$WORK/wire.log" \
    --frame-a "$frame_a" \
    --frame-b "$frame_b" \
    --frame-none "$frame_none" \
    --frame-restored "$frame_restored"

say "X06 logical display PASS (evidence: $WORK)"
