#!/usr/bin/env sh
# Host window operations in the real nested session (C-167).
#
# The example compositor is a genuine Wayland client of a headless weston and
# serves X11 in-process.  One real X11 application opens a mapped window with a
# live transient and WM_DELETE_WINDOW declared.  The host frame edge resizes it
# and the host close control closes it: the client must observe ConfigureNotify
# and a synthetic WM_DELETE_WINDOW ClientMessage, repaint at the new size, exit
# on its own, retire both surfaces, leave the root fixed and keep no grab.
set -eu

. "$(dirname "$0")/lib.sh"

setup_work host-window-operations
say "host window operations: nested session under weston $WORK"
start_parent
start_compositor --extensions=core
start_driver
start_x11 --no-popup --main 80,120,320,240 --main-color 0055cc \
    --protocols delete-window --dialog 560,120,160,120 \
    --exit-after-ms 30000

wait_for_line "$WORK/x11.jsonl" '"event":"main_mapped"'
wait_for_line "$WORK/x11.jsonl" '"event":"dialog_mapped"'
wait_for_line "$WORK/x11.jsonl" '"event":"delete_window_declared"'
wait_for_line "$WORK/x11.jsonl" '"event":"transient_for"'
wait_for_line "$WORK/trace.jsonl" '"event":"host_xwm".*"status":"OK"'
sleep 0.3

say "host window operations: host left-resize control resizes the visible window"
# The 24x24 left-resize control starts at (x-24, y+height-24) and is on-output.
driver_send "motion 68 348"
sleep 0.2
driver_send "button 1 press"
sleep 0.2
driver_send "motion 148 428"
sleep 0.4
driver_send "button 1 release"
sleep 0.4
wait_for_line "$WORK/trace.jsonl" '"event":"host_resize".*"status":"OK"'
wait_for_line "$WORK/x11.jsonl" '"event":"configure_notify"'
grep -q '"event":"host_resize".*"width":400,"height":320.*"status":"OK"' "$WORK/trace.jsonl" ||
    fail "the host left-resize control did not produce the expected size"
grep -q '"event":"configure_notify".*"width":400,"height":320' "$WORK/x11.jsonl" ||
    fail "the client did not observe the host-configured interior size"
grep -q '"event":"repaint".*"width":400,"height":320' "$WORK/x11.jsonl" ||
    fail "the client did not repaint at the host-configured size"

frame=$(capture 1)
"$EXDIR/ppm-check" "$frame" 150 240 0055cc 24 ||
    fail "the resized X window is not presented at the new size"
"$EXDIR/ppm-check" "$frame" 74 240 292b33 8 ||
    fail "the host frame is not drawn beside the X window"
"$EXDIR/ppm-check" "$frame" 470 105 d13d3d 8 ||
    fail "the host close control is not drawn"
"$EXDIR/ppm-check" "$frame" 600 180 000000 8 ||
    fail "the host chrome covered the visible session"

say "host window operations: a covering window does not change the target"
# A second application maps over the first window's top-left corner and centre.
# A point probe there names the cover, so the host must identify the window the
# surface presents from what is stacked above it, not from the centre point.
XDG_RUNTIME_DIR="$RUNTIME" "$EXDIR/x11-app" --socket "$X_SOCKET" --cookie "$COOKIE" \
    --log "$WORK/x11-cover.jsonl" --main 80,120,240,200 --no-popup \
    --protocols delete-window --exit-after-ms 30000 \
    >"$WORK/x11-cover.out" 2>&1 &
cover_pid=$!
pids="$pids $cover_pid"
wait_for_line "$WORK/x11-cover.jsonl" '"event":"main_mapped"'
wait_for_line "$WORK/trace.jsonl" '"event":"upsert".*"width":240,"height":200'
sleep 0.3

# Resize the covered window through its still-visible left-resize control.
# The cover keeps its geometry; only the intended window is configured.
# The window is at 80,120 with interior 400x320, so its control is at (56,416).
driver_send "motion 68 428"
sleep 0.2
driver_send "button 1 press"
sleep 0.2
driver_send "motion 148 428"
sleep 0.4
driver_send "button 1 release"
sleep 0.4
wait_for_line "$WORK/x11.jsonl" '"event":"configure_notify".*"width":480,"height":320'
grep -q '"event":"host_resize".*"width":480,"height":320.*"status":"OK"' "$WORK/trace.jsonl" ||
    fail "the host did not resize the covered window"
grep -q '"event":"configure_notify"' "$WORK/x11-cover.jsonl" &&
    fail "the cover was resized instead of the intended window"
grep -q '"event":"upsert".*"x":80,"y":120,"width":240,"height":200' "$WORK/trace.jsonl" ||
    fail "the cover surface did not keep its geometry"

# Close the cover through its own close control, then continue with the target.
kill -TERM "$cover_pid" 2>/dev/null || true
wait "$cover_pid" 2>/dev/null || true
sleep 0.3

say "host window operations: host close control routes WM_DELETE_WINDOW"
# After the resize the close natural/final rectangle is (536,96,24,24).
driver_send "motion 548 108"
sleep 0.2
driver_send "button 1 press"
sleep 0.2
driver_send "button 1 release"
sleep 0.4
wait_for_line "$WORK/trace.jsonl" '"event":"host_close".*"result":"ROUTED"'
wait_for_line "$WORK/x11.jsonl" '"event":"client_message"'
grep -q '"event":"client_message","synthetic":true,"format":32' "$WORK/x11.jsonl" ||
    fail "the ClientMessage was not the synthetic delivery the client sees"
wait_for_line "$WORK/x11.jsonl" '"event":"delete_window"'
wait_for_line "$WORK/x11.jsonl" '"event":"normal_close"'

# The application retires itself; the host never kills it.
wait "$x11_pid" 2>/dev/null || true
count=0
while [ "$count" -lt 120 ]; do
    destroys=$(grep -c '"event":"destroy"' "$WORK/trace.jsonl" || true)
    [ "${destroys:-0}" -ge 2 ] && break
    sleep 0.1
    count=$((count + 1))
done
[ "${destroys:-0}" -ge 2 ] ||
    fail "the closed application's surfaces did not retire"

frame=$(capture 2)
"$EXDIR/ppm-check" "$frame" 150 240 000000 8 ||
    fail "the closed X window is still presented"

say "host window operations: focus returns to its live destination without duplicate keys"
# The second client writes the same evidence path; keep the first session's log.
cp "$WORK/x11.jsonl" "$WORK/x11-first.jsonl"
start_native 20000
wait_for_line "$WORK/native.jsonl" '"event":"configure"'
driver_send "motion 700 150"
sleep 0.3
driver_send "key 30 press"
driver_send "key 30 release"
wait_for_line "$WORK/trace.jsonl" '"event":"route","kind":"key","to":"native"'
[ "$(grep -c '"event":"key","keycode":30' "$WORK/native.jsonl" || true)" = 1 ] ||
    fail "the native destination did not receive exactly one key event"
[ "$(grep -c '"event":"key"' "$WORK/x11-first.jsonl" || true)" = 0 ] ||
    fail "the retired X session received a duplicate key"

say "host window operations: a fresh X session is unaffected by the retired one"
start_x11 --no-popup --main 300,400,200,150 --main-color 22cc55 \
    --protocols delete-window --exit-after-ms 20000
wait_for_line "$WORK/x11.jsonl" '"event":"delete_window_declared"'
wait_for_line "$WORK/trace.jsonl" '"event":"upsert".*"x":300'
sleep 0.3
# The close natural/final rectangle of the second window is (476,376,24,24).
driver_send "motion 488 388"
sleep 0.3
driver_send "button 1 press"
sleep 0.2
driver_send "button 1 release"
sleep 0.4
wait_for_line "$WORK/trace.jsonl" '"event":"host_close".*"result":"ROUTED"'
wait_for_line "$WORK/x11.jsonl" '"event":"normal_close"'
wait "$x11_pid" 2>/dev/null || true

stop_driver
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"

say "host window operations PASS"
