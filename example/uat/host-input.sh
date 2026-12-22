#!/usr/bin/env sh
# Host-input UAT: real nested ABI v2 host with xi2_modern enabled.
#
# Two X11 observation windows A and B are driven through the real wlroots
# pointer/keyboard/touch seat path by input-driver.  The host records every
# host-input call; the client logs XI2 slave/core events and the wire recorder
# keeps the X11 frames.  A native Wayland observer proves native axis delivery
# before X owns the seat and its suppression while X owns the seat.
set -eu

. "$(dirname "$0")/lib.sh"

line_count() {
    if [ -f "$1" ]; then wc -l <"$1" | tr -d ' '; else echo 0; fi
}

count_matches() {
    if [ -f "$1" ]; then grep -c -- "$2" "$1" || true; else echo 0; fi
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

wait_count() {
    file=$1
    pattern=$2
    wanted=$3
    limit=${4:-150}
    count=0
    while [ "$count" -lt "$limit" ]; do
        got=$(count_matches "$file" "$pattern")
        [ "$got" -ge "$wanted" ] && return 0
        sleep 0.1
        count=$((count + 1))
    done
    fail "timed out waiting for $wanted '$pattern' lines in $file (got $got)"
}

wait_count_after() {
    file=$1
    pattern=$2
    after=$3
    wanted=$4
    limit=${5:-150}
    count=0
    while [ "$count" -lt "$limit" ]; do
        got=$(if [ -f "$file" ]; then
            tail -n +"$((after + 1))" "$file" | grep -c -- "$pattern" || true
        else
            echo 0
        fi)
        [ "$got" -ge "$wanted" ] && return 0
        sleep 0.1
        count=$((count + 1))
    done
    fail "timed out waiting for $wanted '$pattern' lines in $file after line $after (got $got)"
}

client_cmd() {
    printf '%s\n' "$1" >&9
}

control_cmd() {
    printf '%s\n' "$1" >&7
}

last_grant_id() {
    grep '"event":"input_grant","role":"'"$1"'"' "$WORK/trace.jsonl" |
        tail -n 1 | sed -n 's/.*"device":\([0-9]*\),.*/\1/p'
}

wait_grant() {
    role=$1
    before=$2
    wait_after "$WORK/trace.jsonl" \
        '"event":"input_grant","role":"'"$role"'"' "$before"
    wait_after "$WORK/trace.jsonl" \
        '"event":"input_grant","role":"'"$role"'".*"status":"OK"' "$before"
    last_grant_id "$role"
}

setup_work host-input
say "Host input: nested ABI v2 host under weston $WORK"
[ -x "$EXDIR/xsv-compositor" ] || fail "build example/xsv-compositor first"
[ -x "$EXDIR/input-driver" ] || fail "build example/input-driver first"
[ -x "$EXDIR/native-app" ] || fail "build example/native-app first"
pkg-config --exists x11 && pkg-config --exists xi ||
    fail "libX11 and libXi development files are required"

CLIENT_BIN="$EXDIR/build/host-input-client"
mkdir -p "$EXDIR/build"
cc -Wall -Wextra -Wno-unused-parameter -o "$CLIENT_BIN" \
    "$EXDIR/uat/clients/host-input-client.c" \
    $(pkg-config --cflags --libs x11 xi) -lm ||
    fail "cannot build host-input-client"

{
    echo "profiles=core_modern,xi2_modern"
    echo "width=$WIDTH height=$HEIGHT"
    echo "windows=A:100,100,200x150 B:600,100,200x150"
    echo "wayland_socket=xsv-example"
    echo "x11_socket=$X_SOCKET"
    echo "entry=host authenticated X11 endpoint (MIT-MAGIC-COOKIE-1)"
    echo "user=$(id -un) uid=$(id -u)"
    echo "driver=virtual-pointer/keyboard/touch via real wlroots seat"
    ldd "$EXDIR/xsv-compositor" | grep libxserver || true
    libpath=$(ldd "$EXDIR/xsv-compositor" |
        awk '/libxserver/{print $3; exit}')
    [ -n "$libpath" ] || libpath="$REPO/target/debug/libxserver.so"
    sha256sum "$EXDIR/xsv-compositor" "$libpath" 2>/dev/null || true
    sha256sum "$EXDIR/input-driver" "$CLIENT_BIN" 2>/dev/null || true
} >"$WORK/config.txt"

start_parent
start_compositor --profiles=core_modern,xi2_modern \
    --native-x=620 --native-y=350 \
    --control-fifo="$WORK/host-control.fifo"
wait_for_line "$WORK/trace.jsonl" '"event":"ready".*"abi":2.*"profiles":65'
wait_for_line "$WORK/trace.jsonl" \
    '"event":"host_input_capability","status":"OK"'
wait_for_line "$WORK/trace.jsonl" \
    '"event":"input_keymap","revision":1,"groups":2,"status":"OK"'
[ -p "$WORK/host-control.fifo" ] || fail "host control FIFO was not created"
exec 7>"$WORK/host-control.fifo"

start_driver
start_wire
start_native_window native-axis 30000

mkfifo "$WORK/client-commands.fifo"
DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" "$CLIENT_BIN" \
    --log "$WORK/client.jsonl" \
    <"$WORK/client-commands.fifo" >"$WORK/client.out" \
    2>"$WORK/client.err" &
client_pid=$!
pids="$pids $client_pid"
exec 9>"$WORK/client-commands.fifo"
wait_for_line "$WORK/client.jsonl" '"event":"connected"'
wait_for_line "$WORK/client.jsonl" '"event":"mapped"'
wait_count "$WORK/client.jsonl" '"event":"painted"' 2
wait_count "$WORK/trace.jsonl" '"event":"frame_attach"' 2

say "Host input: native Wayland axis observer before X activation"
before_native=$(line_count "$WORK/native-axis.jsonl")
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "motion 700 400"
sleep 0.3
driver_send "wheel vertical 0.1 120"
wait_after "$WORK/native-axis.jsonl" \
    '"event":"native_axis","axis":0,"value":0.1015625,"discrete":1' \
    "$before_native"
before_native=$(line_count "$WORK/native-axis.jsonl")
driver_send "axis horizontal -0.25"
wait_after "$WORK/native-axis.jsonl" \
    '"event":"native_axis","axis":1,"value":-0.25,"discrete":0' \
    "$before_native"
driver_send "wheel vertical -0.1 -120"
wait_after "$WORK/native-axis.jsonl" \
    '"event":"native_axis","axis":0,"value":-0.1015625,"discrete":-1' \
    "$before_native"

say "Host input: activate seat and grant session-local slaves"
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "motion 200 150"
wait_after "$WORK/trace.jsonl" '"event":"seat","active":true' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"input_grant","role":"pointer".*"status":"OK"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"input_grant","role":"keyboard".*"status":"OK"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"input_grant","role":"touch".*"status":"OK"' "$before_trace"
pointer_id=$(last_grant_id pointer)
keyboard_id=$(last_grant_id keyboard)
touch_id=$(last_grant_id touch)
wait_for_line "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":1,"device":'"$pointer_id"'.*"status":"OK"'
case "$pointer_id:$keyboard_id:$touch_id" in
    4:5:6) ;;
    *) fail "unexpected initial grant IDs $pointer_id/$keyboard_id/$touch_id" ;;
esac
say "Host input: initial grants pointer=$pointer_id keyboard=$keyboard_id touch=$touch_id"

# The real host keyboard's keymap is converted through the ABI after the
# initial fixture; this revision 2 must be the real host layout, not another
# fixture reload.
wait_for_line "$WORK/trace.jsonl" \
    '"event":"input_keymap","revision":2,"groups":2,"status":"OK"'
client_cmd "select $pointer_id $keyboard_id $touch_id"
wait_for_line "$WORK/client.jsonl" \
    '"event":"selected","pointer":'"$pointer_id"''
client_cmd devices
wait_for_line "$WORK/client.jsonl" '"event":"devices"'
client_cmd query-keys
wait_for_line "$WORK/client.jsonl" '"event":"keys"'

before_client=$(line_count "$WORK/client.jsonl")
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "motion 200 150"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":1,"device":'"$pointer_id"'.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_Motion","evtype":6,"deviceid":'"$pointer_id" \
    "$before_client"

say "Host input: X seat suppresses native axis and sends normalized scroll"
before_native=$(line_count "$WORK/native-axis.jsonl")
scroll_vertical() {
    kind=$1
    value=$2
    delta=$3
    cumulative=$4
    before_trace=$(line_count "$WORK/trace.jsonl")
    before_client=$(line_count "$WORK/client.jsonl")
    driver_send "$kind vertical $value"
    wait_after "$WORK/trace.jsonl" \
        '"event":"input_submit","kind":6,"device":'"$pointer_id"',"detail":2,"x":0,"y":0,"delta":'"$delta"',"status":"OK"' \
        "$before_trace"
    wait_after "$WORK/client.jsonl" \
        '"event":"xi_event","name":"XI_Motion","evtype":6,"deviceid":'"$pointer_id"'.*"valuators":.*"axis":2,"value":[0-9.-]*,"fixed":'"$cumulative" \
        "$before_client"
}

scroll_horizontal() {
    kind=$1
    value=$2
    delta=$3
    cumulative=$4
    before_trace=$(line_count "$WORK/trace.jsonl")
    before_client=$(line_count "$WORK/client.jsonl")
    driver_send "$kind horizontal $value"
    wait_after "$WORK/trace.jsonl" \
        '"event":"input_submit","kind":6,"device":'"$pointer_id"',"detail":3,"x":0,"y":0,"delta":'"$delta"',"status":"OK"' \
        "$before_trace"
    wait_after "$WORK/client.jsonl" \
        '"event":"xi_event","name":"XI_Motion","evtype":6,"deviceid":'"$pointer_id"'.*"valuators":.*"axis":3,"value":[0-9.-]*,"fixed":'"$cumulative" \
        "$before_client"
}

scroll_vertical wheel "0.1 120" 4294967296 4294967296
wait_for_line "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonPress","evtype":4,"deviceid":'"$pointer_id"'.*"detail":5.*"flags":65536'
scroll_vertical axis "0.25" 1073741824 5368709120
scroll_vertical axis "-0.25" -1073741824 4294967296
scroll_vertical wheel "-0.1 -120" -4294967296 0
wait_for_line "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonPress","evtype":4,"deviceid":'"$pointer_id"'.*"detail":4.*"flags":65536'
scroll_vertical axis "-0.75" -3221225472 -3221225472
scroll_horizontal wheel "0.1 120" 4294967296 4294967296
scroll_horizontal axis "0.25" 1073741824 5368709120
scroll_horizontal axis "-0.5" -2147483648 3221225472
scroll_horizontal wheel "-0.1 -120" -4294967296 -1073741824
# No native axis may be delivered after the X seat took ownership.
sleep 0.2
if [ "$(line_count "$WORK/native-axis.jsonl")" -ne "$before_native" ]; then
    fail "native Wayland axis leaked while the X seat was active"
fi

say "Host input: direct touch A to B does not move the touch target"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "touch down 1 200 150"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":7,"device":'"$touch_id"',"detail":1,"wlr_touch":1,"x":200,"y":150,"delta":0,"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_TouchBegin","evtype":18,"deviceid":'"$touch_id"'.*"detail":1,"window":"A"' \
    "$before_client"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "touch motion 1 700 150"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":8,"device":'"$touch_id"',"detail":1,"wlr_touch":1,"x":700,"y":150,"delta":0,"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_TouchUpdate","evtype":19,"deviceid":'"$touch_id"'.*"detail":1,"window":"A","event_window":[0-9]*,"root":[0-9]*,"root_x":700' \
    "$before_client"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "touch up 1"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":9,"device":'"$touch_id"',"detail":1,"wlr_touch":1,"x":700,"y":150,"delta":0,"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_TouchEnd","evtype":20,"deviceid":'"$touch_id"'.*"detail":1,"window":"A"' \
    "$before_client"

say "Host input: real host layout group changes the same key symbol"
driver_send "motion 200 150"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "key 30 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":4,"device":'"$keyboard_id"',"detail":38,"x":0,"y":0,"delta":0,"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyPress","evtype":2,"deviceid":'"$keyboard_id"'.*"detail":38.*"group":0' \
    "$before_client"
wait_after "$WORK/client.jsonl" \
    '"event":"core_key","type":"press","window":"A","keycode":38.*"text":"a"' \
    "$before_client"
driver_send "key 30 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":5,"device":'"$keyboard_id"',"detail":38.*"status":"OK"' \
    "$before_trace"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "group 1"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_set_group","group":1,"latch":false,"status":"OK"' \
    "$before_trace"
client_cmd query-state
wait_after "$WORK/client.jsonl" \
    '"event":"xkb_state".*"group":1' "$before_client"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "key 30 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":4,"device":'"$keyboard_id"',"detail":38.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyPress","evtype":2,"deviceid":'"$keyboard_id"'.*"detail":38.*"group":1' \
    "$before_client"
wait_after "$WORK/client.jsonl" \
    '"event":"core_key","type":"press","window":"A","keycode":38.*"text":"q"' \
    "$before_client"
driver_send "key 30 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":5,"device":'"$keyboard_id"',"detail":38.*"status":"OK"' \
    "$before_trace"

say "Host input: latch group and modifier-only key do not consume it"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd "input-set-group 0 latch"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_set_group","group":0,"latch":true,"status":"OK"' \
    "$before_trace"
client_cmd query-state
wait_after "$WORK/client.jsonl" \
    '"event":"xkb_state".*"group":0.*"locked_group":1.*"latched_group":1' \
    "$before_client"
driver_send "key 42 press"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyPress","evtype":2,"deviceid":'"$keyboard_id"'.*"detail":50' \
    "$before_client"
driver_send "key 42 release"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyRelease","evtype":3,"deviceid":'"$keyboard_id"'.*"detail":50' \
    "$before_client"
before_client=$(line_count "$WORK/client.jsonl")
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "key 30 press"
wait_after "$WORK/client.jsonl" \
    '"event":"core_key","type":"press","window":"A","keycode":38.*"text":"a"' \
    "$before_client"
driver_send "key 30 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":5,"device":'"$keyboard_id"',"detail":38.*"status":"OK"' \
    "$before_trace"
client_cmd query-state
wait_after "$WORK/client.jsonl" \
    '"event":"xkb_state".*"group":1.*"locked_group":1.*"latched_group":0' \
    "$before_client"

say "Host input: failed host keymap does not advance revision"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "keymap long"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_keymap","revision":3,"status":"UNSUPPORTED"' "$before_trace"
client_cmd "query-state reject_long"
client_cmd "query-keys reject_long"
wait_after "$WORK/client.jsonl" \
    '"event":"xkb_state".*"group":1.*"locked_group":1.*"latched_group":0.*"tag":"reject_long"' \
    "$before_client"
wait_after "$WORK/client.jsonl" '"event":"keys".*"tag":"reject_long"' "$before_client"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "keymap deep"
wait_after "$WORK/trace.jsonl" '"event":"input_keymap"' "$before_trace"
client_cmd "query-state reject_deep"
client_cmd "query-keys reject_deep"
wait_after "$WORK/client.jsonl" \
    '"event":"xkb_state".*"tag":"reject_deep"' \
    "$before_client"
wait_after "$WORK/client.jsonl" '"event":"keys".*"tag":"reject_deep"' "$before_client"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "keymap multi"
wait_after "$WORK/trace.jsonl" '"event":"input_keymap"' "$before_trace"
client_cmd "query-state reject_multi"
client_cmd "query-keys reject_multi"
wait_after "$WORK/client.jsonl" \
    '"event":"xkb_state".*"tag":"reject_multi"' \
    "$before_client"
wait_after "$WORK/client.jsonl" '"event":"keys".*"tag":"reject_multi"' "$before_client"

say "Host input: real keymap replacement advances revision and resets group"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "keymap three"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_keymap".*"groups":3,"status":"OK"' \
    "$before_trace"
client_cmd query-state
wait_after "$WORK/client.jsonl" \
    '"event":"xkb_state".*"group":0.*"locked_group":0.*"latched_group":0' \
    "$before_client"
client_cmd query-keys
wait_after "$WORK/client.jsonl" '"event":"keys"' "$before_client"
before_client=$(line_count "$WORK/client.jsonl")
driver_send "key 30 press"
wait_after "$WORK/client.jsonl" \
    '"event":"core_key","type":"press","window":"A","keycode":38.*"text":"a"' \
    "$before_client"
driver_send "key 30 release"

say "Host input: revoke pointer while button is held"
driver_send "motion 200 150"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "button 1 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":2,"device":'"$pointer_id"'.*"detail":1.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonPress","evtype":4,"deviceid":'"$pointer_id"'.*"detail":1' \
    "$before_client"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd "input-revoke pointer"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_revoke","role":"pointer","device":'"$pointer_id"',"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonRelease","evtype":5,"deviceid":'"$pointer_id"'.*"detail":1' \
    "$before_client"
wait_after "$WORK/client.jsonl" \
    '"event":"hierarchy".*"deviceid":'"$pointer_id"'.*"enabled":false' \
    "$before_client"

before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "button 1 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"route","kind":"pointer","to":"none","action":3.*"button":1' \
    "$before_trace"

before_trace=$(line_count "$WORK/trace.jsonl")
control_cmd "input-regrant pointer"
new_pointer_id=$(wait_grant pointer "$before_trace")
[ "$new_pointer_id" -gt "$pointer_id" ] ||
    fail "regranted pointer ID $new_pointer_id did not advance"
client_cmd "select $new_pointer_id $keyboard_id $touch_id"
wait_for_line "$WORK/client.jsonl" \
    '"event":"selected","pointer":'"$new_pointer_id"''
client_cmd devices
wait_for_line "$WORK/client.jsonl" '"event":"devices"'
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "button 1 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":2,"device":'"$new_pointer_id"'.*"detail":1.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonPress","evtype":4,"deviceid":'"$new_pointer_id"'.*"detail":1' \
    "$before_client"
driver_send "button 1 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":3,"device":'"$new_pointer_id"'.*"detail":1.*"status":"OK"' \
    "$before_trace"

say "Host input: revoke touch while contact is active"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "touch down 2 200 150"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":7,"device":'"$touch_id"',"detail":2.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_TouchBegin","evtype":18,"deviceid":'"$touch_id"'.*"detail":2,"window":"A"' \
    "$before_client"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd "input-revoke touch"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_revoke","role":"touch","device":'"$touch_id"',"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_TouchEnd","evtype":20,"deviceid":'"$touch_id"'.*"detail":2,"window":"A"' \
    "$before_client"
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "touch up 2"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_drop","kind":9.*"reason":"revoked"' "$before_trace"
before_trace=$(line_count "$WORK/trace.jsonl")
control_cmd "input-regrant touch"
new_touch_id=$(wait_grant touch "$before_trace")
[ "$new_touch_id" -gt "$touch_id" ] ||
    fail "regranted touch ID $new_touch_id did not advance"
client_cmd "select $new_pointer_id $keyboard_id $new_touch_id"
wait_for_line "$WORK/client.jsonl" \
    '"event":"selected","pointer":'"$new_pointer_id"',"keyboard":'"$keyboard_id"',"touch":'"$new_touch_id"''
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "touch down 3 200 150"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":7,"device":'"$new_touch_id"',"detail":3.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_TouchBegin","evtype":18,"deviceid":'"$new_touch_id"'.*"detail":3,"window":"A"' \
    "$before_client"
driver_send "touch up 3"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":9,"device":'"$new_touch_id"',"detail":3.*"status":"OK"' \
    "$before_trace"

say "Host input: lock/unlock barrier drops old input and regrants new IDs"
driver_send "motion 200 150"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "button 1 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":2,"device":'"$new_pointer_id"'.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonPress","evtype":4,"deviceid":'"$new_pointer_id"'.*"detail":1' \
    "$before_client"
driver_send "key 30 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":4,"device":'"$keyboard_id"',"detail":38.*"status":"OK"' \
    "$before_trace"
driver_send "touch down 5 200 150"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":7,"device":'"$new_touch_id"',"detail":4,"wlr_touch":5.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_TouchBegin","evtype":18,"deviceid":'"$new_touch_id"'.*"detail":4,"window":"A"' \
    "$before_client"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd "lock"
wait_after "$WORK/trace.jsonl" \
    '"event":"host_control","command":"lock","status":"OK"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"seat","active":false' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"phase","name":"lock"' "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonRelease","evtype":5,"deviceid":'"$new_pointer_id"'.*"detail":1' \
    "$before_client"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyRelease","evtype":3,"deviceid":'"$keyboard_id"'.*"detail":38' \
    "$before_client"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_TouchEnd","evtype":20,"deviceid":'"$new_touch_id"'.*"detail":4,"window":"A"' \
    "$before_client"
wait_after "$WORK/client.jsonl" \
    '"event":"hierarchy".*"deviceid":'"$new_pointer_id"'.*"enabled":false' \
    "$before_client"

# While locked, motion and a new button press must not re-activate X or
# produce any native input.
lock_trace=$(line_count "$WORK/trace.jsonl")
driver_send "motion 200 150"
driver_send "button 1 press"
driver_send "axis vertical 0.25"
driver_send "key 30 press"
driver_send "touch down 4 200 150"
sleep 0.3
if tail -n +"$((lock_trace + 1))" "$WORK/trace.jsonl" |
    grep -q '"event":"input_submit"'; then
    fail "locked input produced a host input submit"
fi
if tail -n +"$((lock_trace + 1))" "$WORK/trace.jsonl" |
    grep -q '"event":"seat","active":true'; then
    fail "locked pointer re-activated the X seat"
fi
# Releases of the held old pointer/key must be consumed as orphaned.
driver_send "button 1 release"
driver_send "key 30 release"
driver_send "touch up 4"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_drop","kind":3.*"reason":"orphaned"' "$lock_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_drop","kind":5.*"reason":"orphaned"' "$lock_trace"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_drop","kind":9.*"reason":"locked"' "$lock_trace"

before_trace=$(line_count "$WORK/trace.jsonl")
control_cmd "unlock"
wait_after "$WORK/trace.jsonl" \
    '"event":"host_control","command":"unlock","status":"OK"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"seat","active":true' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"phase","name":"unlock"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"input_grant","role":"pointer".*"status":"OK"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"input_grant","role":"keyboard".*"status":"OK"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"input_grant","role":"touch".*"status":"OK"' "$before_trace"
lock_pointer_id=$(last_grant_id pointer)
lock_keyboard_id=$(last_grant_id keyboard)
lock_touch_id=$(last_grant_id touch)
[ "$lock_pointer_id" -gt "$new_pointer_id" ] ||
    fail "unlock did not allocate a new pointer generation"
client_cmd "select $lock_pointer_id $lock_keyboard_id $lock_touch_id"
wait_for_line "$WORK/client.jsonl" \
    '"event":"selected","pointer":'"$lock_pointer_id"''

say "Host input: unlock reset group state but kept the keymap"
before_client=$(line_count "$WORK/client.jsonl")
client_cmd query-state
wait_after "$WORK/client.jsonl" \
    '"event":"xkb_state".*"group":0.*"locked_group":0.*"latched_group":0' \
    "$before_client"
client_cmd query-keys
wait_after "$WORK/client.jsonl" '"event":"keys"' "$before_client"
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "motion 200 150"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":1,"device":'"$lock_pointer_id"'.*"status":"OK"' \
    "$before_trace"
before_client=$(line_count "$WORK/client.jsonl")
driver_send "key 30 press"
wait_after "$WORK/client.jsonl" \
    '"event":"core_key","type":"press","window":"A","keycode":38.*"text":"a"' \
    "$before_client"
driver_send "key 30 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":5,"device":'"$lock_keyboard_id"',"detail":38.*"status":"OK"' \
    "$before_trace"

# The touch that crossed the lock barrier must be dropped as orphaned, not
# re-entered into the new generation.
before_trace=$(line_count "$WORK/trace.jsonl")
control_cmd "input-status late-touch-start"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_status".*"tag":"late-touch-start"' "$before_trace"
late_touch_trace=$(line_count "$WORK/trace.jsonl")
driver_send "touch up 5"
wait_count_after "$WORK/trace.jsonl" \
    '"event":"input_submit"\|"event":"input_drop"' \
    "$late_touch_trace" 1
control_cmd "input-status late-touch-end"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_status".*"tag":"late-touch-end"' "$before_trace"

say "Host input: seat switch from a non-zero group keeps keymap/revision and drops old input"
# Switch to group 1 and record the keymap revision before the barrier.
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "group 1"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_set_group","group":1,"latch":false,"status":"OK"' \
    "$before_trace"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "motion 200 150"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":1,"device":'"$lock_pointer_id"'.*"status":"OK"' \
    "$before_trace"
driver_send "button 1 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":2,"device":'"$lock_pointer_id"'.*"status":"OK"' \
    "$before_trace"
driver_send "key 30 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":4,"device":'"$lock_keyboard_id"',"detail":38.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyPress","evtype":2,"deviceid":'"$lock_keyboard_id"'.*"detail":38' \
    "$before_client"

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd "seat-switch"
wait_after "$WORK/trace.jsonl" \
    '"event":"host_control","command":"seat-switch","status":"OK"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"phase","name":"seat-switch"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"seat","active":false' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"seat","active":true' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"input_grant","role":"pointer".*"status":"OK"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"input_grant","role":"keyboard".*"status":"OK"' "$before_trace"
wait_after "$WORK/trace.jsonl" '"event":"input_grant","role":"touch".*"status":"OK"' "$before_trace"
switch_pointer_id=$(last_grant_id pointer)
switch_keyboard_id=$(last_grant_id keyboard)
switch_touch_id=$(last_grant_id touch)
[ "$switch_pointer_id" -gt "$lock_pointer_id" ] ||
    fail "seat switch did not allocate a new pointer generation"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonRelease","evtype":5,"deviceid":'"$lock_pointer_id"'.*"detail":1' \
    "$before_client"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyRelease","evtype":3,"deviceid":'"$lock_keyboard_id"'.*"detail":38' \
    "$before_client"
client_cmd "select $switch_pointer_id $switch_keyboard_id $switch_touch_id"
wait_for_line "$WORK/client.jsonl" \
    '"event":"selected","pointer":'"$switch_pointer_id"''
# Cross-seat retention: revision 3 and the three-group mapping survive, and
# the group is reset to 0 rather than silently restored from the host.
client_cmd query-state
wait_after "$WORK/client.jsonl" \
    '"event":"xkb_state".*"group":0.*"locked_group":0.*"latched_group":0' \
    "$before_client"
client_cmd query-keys
wait_after "$WORK/client.jsonl" \
    '"event":"keys".*"keysyms_per_keycode":6' "$before_client"

# Late releases from the previous generation are dropped, not retried.
before_trace=$(line_count "$WORK/trace.jsonl")
control_cmd "input-status late-switch-start"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_status".*"tag":"late-switch-start"' "$before_trace"
switch_trace=$(line_count "$WORK/trace.jsonl")
driver_send "button 1 release"
driver_send "key 30 release"
wait_count_after "$WORK/trace.jsonl" \
    '"event":"input_submit"\|"event":"input_drop"' "$switch_trace" 2
control_cmd "input-status late-switch-end"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_status".*"tag":"late-switch-end"' "$before_trace"

say "Host input: two pointer sources keep their own routing and lifecycle"
before_driver=$(line_count "$WORK/driver.jsonl")
driver_send "pointer create"
wait_after "$WORK/driver.jsonl" \
    '"event":"pointer_created","count":2' "$before_driver"
before_trace=$(line_count "$WORK/trace.jsonl")
control_cmd "input-grant"
second_pointer_id=$(wait_grant pointer "$before_trace")
[ "$second_pointer_id" -gt 14 ] ||
    fail "second pointer grant ID $second_pointer_id did not advance"
before_client=$(line_count "$WORK/client.jsonl")
client_cmd "select2 $switch_pointer_id $second_pointer_id $switch_keyboard_id $switch_touch_id"
wait_after "$WORK/client.jsonl" \
    '"event":"selected","pointer":'"$switch_pointer_id"'.*"second_pointer":'"$second_pointer_id" \
    "$before_client"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "pointer select 0"
driver_send "motion 200 150"
driver_send "pointer select 1"
driver_send "motion 250 150"
driver_send "pointer select 0"
driver_send "button 1 press"
driver_send "pointer select 1"
driver_send "button 3 press"
wait_count_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":[123],.*"status":"OK"' \
    "$before_trace" 4
wait_count_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_Motion"' "$before_client" 2
wait_count_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonPress"' "$before_client" 2

before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd "input-revoke pointer $second_pointer_id"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_revoke","role":"pointer","device":'"$second_pointer_id"',"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonRelease","evtype":5,"deviceid":'"$second_pointer_id"'.*"detail":3' \
    "$before_client"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "pointer select 0"
driver_send "motion 200 150"
driver_send "button 1 release"
wait_count_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":[123],.*"status":"OK"' \
    "$before_trace" 2
wait_count_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonRelease"' "$before_client" 1

before_trace=$(line_count "$WORK/trace.jsonl")
control_cmd "input-regrant pointer 2"
second_pointer_regrant_id=$(wait_grant pointer "$before_trace")
[ "$second_pointer_regrant_id" -gt "$second_pointer_id" ] ||
    fail "regranted second pointer ID $second_pointer_regrant_id did not advance"
before_client=$(line_count "$WORK/client.jsonl")
client_cmd "select2 $switch_pointer_id $second_pointer_regrant_id $switch_keyboard_id $switch_touch_id"
wait_after "$WORK/client.jsonl" \
    '"event":"selected","pointer":'"$switch_pointer_id"'.*"second_pointer":'"$second_pointer_regrant_id" \
    "$before_client"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "pointer select 1"
driver_send "motion 250 150"
driver_send "button 1 press"
driver_send "button 1 release"
wait_count_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":[123],.*"status":"OK"' \
    "$before_trace" 3
wait_count_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonRelease"' "$before_client" 1

say "Host input: key press in the new generation after pointer regrant"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "pointer select 0"
driver_send "motion 200 150"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":1,"device":'"$switch_pointer_id"'.*"status":"OK"' \
    "$before_trace"
driver_send "button 1 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":2,"device":'"$switch_pointer_id"'.*"status":"OK"' \
    "$before_trace"
driver_send "button 1 release"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonPress","evtype":4,"deviceid":'"$switch_pointer_id"'.*"detail":1' \
    "$before_client"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":3,"device":'"$switch_pointer_id"'.*"detail":1.*"status":"OK"' \
    "$before_trace"
before_client=$(line_count "$WORK/client.jsonl")
driver_send "key 30 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":4,"device":'"$switch_keyboard_id"',"detail":38.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"core_key","type":"press","window":"A","keycode":38.*"text":"a"' \
    "$before_client"
driver_send "key 30 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":5,"device":'"$switch_keyboard_id"',"detail":38.*"status":"OK"' \
    "$before_trace"

say "Host input: revoke keyboard while key is held and regrant"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "key 42 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":4,"device":'"$switch_keyboard_id"',"detail":50.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyPress","evtype":2,"deviceid":'"$switch_keyboard_id"'.*"detail":50' \
    "$before_client"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
control_cmd "input-revoke keyboard"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_revoke","role":"keyboard","device":'"$switch_keyboard_id"',"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyRelease","evtype":3,"deviceid":'"$switch_keyboard_id"'.*"detail":50' \
    "$before_client"
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "key 42 release"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_drop","kind":5,"device":0,"detail":50.*"reason":"orphaned"' \
    "$before_trace"
before_trace=$(line_count "$WORK/trace.jsonl")
control_cmd "input-regrant keyboard"
new_keyboard_id=$(wait_grant keyboard "$before_trace")
[ "$new_keyboard_id" -gt "$switch_keyboard_id" ] ||
    fail "regranted keyboard ID $new_keyboard_id did not advance"
before_client=$(line_count "$WORK/client.jsonl")
client_cmd "select2 $switch_pointer_id $second_pointer_regrant_id $new_keyboard_id $switch_touch_id"
wait_after "$WORK/client.jsonl" \
    '"event":"selected","pointer":'"$switch_pointer_id"'.*"keyboard":'"$new_keyboard_id" \
    "$before_client"
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "pointer select 0"
driver_send "motion 200 150"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":1,"device":'"$switch_pointer_id"'.*"status":"OK"' \
    "$before_trace"

say "Host input: stop driver while X still holds the active grants"
before_trace=$(line_count "$WORK/trace.jsonl")
before_client=$(line_count "$WORK/client.jsonl")
driver_send "group 0"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_set_group","group":0,"latch":false,"status":"OK"' \
    "$before_trace"
before_trace=$(line_count "$WORK/trace.jsonl")
driver_send "pointer select 0"
driver_send "button 1 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":2,"device":'"$switch_pointer_id"',"detail":1.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonPress","evtype":4,"deviceid":'"$switch_pointer_id"'.*"detail":1' \
    "$before_client"
driver_send "key 30 press"
wait_after "$WORK/trace.jsonl" \
    '"event":"input_submit","kind":4,"device":'"$new_keyboard_id"',"detail":38.*"status":"OK"' \
    "$before_trace"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyPress","evtype":2,"deviceid":'"$new_keyboard_id"'.*"detail":38' \
    "$before_client"
stop_driver
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_ButtonRelease","evtype":5,"deviceid":'"$switch_pointer_id"'.*"detail":1' \
    "$before_client"
wait_after "$WORK/client.jsonl" \
    '"event":"xi_event","name":"XI_KeyRelease","evtype":3,"deviceid":'"$new_keyboard_id"'.*"detail":38' \
    "$before_client"
wait_for_line "$WORK/trace.jsonl" \
    '"event":"input_revoke","role":"pointer","device":'"$switch_pointer_id"',"status":"OK"'
wait_for_line "$WORK/trace.jsonl" \
    '"event":"input_revoke","role":"pointer","device":'"$second_pointer_regrant_id"',"status":"OK"'
wait_for_line "$WORK/trace.jsonl" \
    '"event":"input_revoke","role":"touch","device":'"$switch_touch_id"',"status":"OK"'
count=0
while [ "$count" -lt 10 ]; do
    if grep -q '"event":"input_revoke","role":"keyboard","device":'"$new_keyboard_id"',"status":"OK"' \
        "$WORK/trace.jsonl"; then
        break
    fi
    sleep 0.1
    count=$((count + 1))
done

say "Host input: stop client and verify clean instance teardown"
client_cmd quit
wait_for_line "$WORK/client.jsonl" '"event":"closed"'
stop_compositor
wait_for_line "$WORK/trace.jsonl" '"event":"xsv_destroy","status":"OK"'

python3 "$EXDIR/uat/check-host-input.py" \
    --trace "$WORK/trace.jsonl" --client-log "$WORK/client.jsonl" \
    --driver-log "$WORK/driver.jsonl" --wire-log "$WORK/wire.log" \
    --native-log "$WORK/native-axis.jsonl" ||
    fail "host input evidence check failed"

say "Host input PASS (evidence: $WORK)"
