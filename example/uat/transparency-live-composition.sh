#!/usr/bin/env sh
# ARGB transparency: live composition steps 1 and 2 (U).
#
# The nested desktop runs the example compositor as an ABI major 2 host with
# `core_modern` and `render_argb` selected and no GPU profile.  A solid blue
# native Wayland window is the background; an independent X11 fixture opens a
# depth-32 ARGB Window Visual top-level on the compositor's authenticated X11
# endpoint from its session launch path (the same `--socket` + cookie entry
# every UAT client uses).
#
# Step 1: place the first view (clear patch, half-alpha red, opaque magenta
# marker) over the blue background; cover it with a second mapped native
# window; move the cover aside with a client-requested host move; resize the
# X11 window from the host frame edge.  The exposed and resized footprint must
# reflect the current view with no stale pixels.
# Step 2: close the first X11 window and observe the blue background restored
# across its full footprint; open the replacement view (clear patch + opaque
# green marker in the magenta rectangle) at the same final geometry from the
# same launch path.  No magenta or other pixels from the closed window may
# appear.
#
# Evidence: the JSON trace carries every public v2 SURFACE_UPSERT / FRAME=9
# record (Surface ID, generation, XID, geometry, frame sequence); the client
# log ties the window XIDs to the geometry, and whole captured footprints are
# compared pixel by pixel.
set -eu

. "$(dirname "$0")/lib.sh"

FRAME_CHECK="python3 $EXDIR/uat/check-transparency-frame.py"
TRACE_CHECK="python3 $EXDIR/uat/check-transparency-trace.py"

setup_work transparency-live-composition
say "ARGB live composition: nested ABI v2 session under weston $WORK"
start_parent
start_compositor --profiles=core_modern,render_argb --x11-above-native \
    --width=1024 --height=600 --native-x=200 --native-y=100
wait_for_line "$WORK/trace.jsonl" '"event":"ready".*"abi":2'
wait_for_line "$WORK/trace.jsonl" '"event":"host_xwm".*"status":"OK"'

say "ARGB live composition: solid blue native background over both X11 window footprints"
start_native_window background 60000 --width=600 --height=400 --color=0000ff

say "ARGB live composition: first transparency view on the authenticated X11 endpoint"
start_x11_log view1 --no-popup --argb-view 1 --main 240,140,320,240 \
    --exit-after-ms 60000
wait_for_line "$WORK/view1.jsonl" '"event":"argb_mapped".*"view":1'
wait_for_line "$WORK/trace.jsonl" '"event":"upsert".*"abi":2.*"width":320,"height":240'
sleep 0.4
first_view_frame=$(capture 1)
$FRAME_CHECK window --ppm "$first_view_frame" --geometry 240,140,320,240 --view 1 \
    --background 0000ff

say "ARGB live composition: cover the X11 window with a second mapped native window"
start_native_window cover 60000 --width=600 --height=400 --color=d08020 \
    --move-on-press --probe-bad-move --probe-stale-move
cover_pid=$native_pid
wait_for_line "$WORK/cover.jsonl" '"event":"invalid_move_request"'
wait_for_line "$WORK/trace.jsonl" '"event":"native_move_rejected".*"reason":"serial"'
sleep 0.4
covered_frame=$(capture 2)
$FRAME_CHECK background --ppm "$covered_frame" --rect 240,140,320,240 --color d08020

say "ARGB live composition: move the cover aside (client-requested host move)"
start_driver
driver_send "motion 400 300"
sleep 0.3
driver_send "button 1 press"
sleep 0.3
driver_send "motion 1000 300"
sleep 0.5
driver_send "button 1 release"
sleep 0.4
wait_for_line "$WORK/trace.jsonl" '"event":"native_move_end"'
wait_for_line "$WORK/cover.jsonl" '"event":"stale_move_request"'
sleep 0.2
uncovered_frame=$(capture 3)
$FRAME_CHECK window --ppm "$uncovered_frame" --geometry 240,140,320,240 --view 1 \
    --background 0000ff

say "ARGB live composition: resize the X11 window from the host left-resize control"
driver_send "motion 228 368"
sleep 0.2
driver_send "button 1 press"
sleep 0.2
driver_send "motion 268 408"
sleep 0.5
driver_send "button 1 release"
sleep 0.5
wait_for_line "$WORK/view1.jsonl" '"event":"repaint".*"width":360'
wait_for_line "$WORK/trace.jsonl" '"event":"upsert".*"abi":2.*"width":360,"height":280'
resized_frame=$(capture 4)
$FRAME_CHECK window --ppm "$resized_frame" --geometry 240,140,360,280 --view 1 \
    --background 0000ff

say "ARGB live composition: cancel an in-flight move; its release stays with the native press"
driver_send "motion 900 300"
sleep 0.2
driver_send "button 1 press"
sleep 0.3
driver_send "motion 950 300"
sleep 0.3
kill -TERM "$cover_pid" 2>/dev/null || true
wait "$cover_pid" 2>/dev/null || true
wait_for_line "$WORK/trace.jsonl" '"event":"native_move_cancel"'
driver_send "motion 400 300"
sleep 0.2
x_buttons_before=$(grep -c '"event":"button"' "$WORK/view1.jsonl" || true)
driver_send "button 1 release"
sleep 0.3
count=0
while [ "$(grep -c '"event":"native_press_release"' "$WORK/trace.jsonl" || true)" -lt 2 ]; do
    [ "$count" -lt 30 ] || fail "the cancelled content press did not release"
    sleep 0.1
    count=$((count + 1))
done
x_buttons_after=$(grep -c '"event":"button"' "$WORK/view1.jsonl" || true)
[ "${x_buttons_after:-0}" -eq "${x_buttons_before:-0}" ] ||
    fail "the cancelled press release was injected into X as an unmatched release"
tail_release=$(grep '"event":"native_press_release"' "$WORK/trace.jsonl" | tail -1)
echo "$tail_release" | grep -q '"seat_buttons":0' ||
    fail "the cancelled content release left wlroots pressed state: $tail_release"

say "ARGB live composition: cancel another move; its release stays off X chrome"
driver_send "motion 700 300"
sleep 0.3
start_native_window cancel_cover 60000 --width=600 --height=400 --color=909090 \
    --move-on-press
cancel_cover_pid=$native_pid
count=0
while [ "$(grep -c '"event":"native_map"' "$WORK/trace.jsonl" || true)" -lt 3 ]; do
    [ "$count" -lt 30 ] || fail "the second native cover did not map"
    sleep 0.1
    count=$((count + 1))
done
driver_send "motion 701 300"
sleep 0.2
driver_send "button 1 press"
count=0
while [ "$(grep -c '"event":"native_move_begin"' "$WORK/trace.jsonl" || true)" -lt 3 ]; do
    [ "$count" -lt 30 ] || fail "the second cancelled move never began"
    sleep 0.1
    count=$((count + 1))
done
driver_send "motion 750 300"
sleep 0.2
kill -TERM "$cancel_cover_pid" 2>/dev/null || true
wait "$cancel_cover_pid" 2>/dev/null || true
count=0
while [ "$(grep -c '"event":"native_move_cancel"' "$WORK/trace.jsonl" || true)" -lt 2 ]; do
    [ "$count" -lt 30 ] || fail "the second move was not cancelled"
    sleep 0.1
    count=$((count + 1))
done
driver_send "motion 234 300"
sleep 0.2
x_buttons_before=$(grep -c '"event":"button"' "$WORK/view1.jsonl" || true)
driver_send "button 1 release"
sleep 0.3
x_buttons_after=$(grep -c '"event":"button"' "$WORK/view1.jsonl" || true)
[ "${x_buttons_after:-0}" -eq "${x_buttons_before:-0}" ] ||
    fail "the chrome release leaked into X or host resize handling"
tail_release=$(grep '"event":"native_press_release"' "$WORK/trace.jsonl" | tail -1)
echo "$tail_release" | grep -q '"seat_buttons":0' ||
    fail "the cancelled press release left wlroots pressed state: $tail_release"

say "ARGB live composition: later X and native clicks pair after the cancelled press"
driver_send "motion 400 300"
sleep 0.2
driver_send "button 1 press"
sleep 0.2
driver_send "button 1 release"
sleep 0.3
wait_for_line "$WORK/trace.jsonl" '"event":"seat","active":true'
[ "$(grep -c '"event":"button","kind":"press"' "$WORK/view1.jsonl" || true)" -eq 1 ] ||
    fail "expected one complete X press after the cancelled move"
[ "$(grep -c '"event":"button","kind":"release"' "$WORK/view1.jsonl" || true)" -eq 1 ] ||
    fail "expected one complete X release after the cancelled move"
driver_send "motion 700 450"
sleep 0.3
driver_send "button 1 press"
sleep 0.2
driver_send "button 1 release"
sleep 0.3
wait_for_line "$WORK/background.jsonl" '"event":"pointer_button","button":1,"state":1'
wait_for_line "$WORK/background.jsonl" '"event":"pointer_button","button":1,"state":0'
[ "$(grep -c '"event":"pointer_button","button":1,"state":1' "$WORK/background.jsonl" || true)" -eq 1 ] ||
    fail "native click delivered more than one press"
[ "$(grep -c '"event":"pointer_button","button":1,"state":0' "$WORK/background.jsonl" || true)" -eq 1 ] ||
    fail "native click delivered more than one release"

say "ARGB live composition: close the first X11 window and observe the blue background"
kill -TERM "$x11_pid" 2>/dev/null || true
wait "$x11_pid" 2>/dev/null || true
wait_for_line "$WORK/trace.jsonl" '"event":"destroy".*"abi":2'
sleep 0.3
closed_window_frame=$(capture 5)
# The retired footprint includes the host chrome ring: 12 px sides and bottom,
# 28 px title strip above the client interior.
$FRAME_CHECK background --ppm "$closed_window_frame" --rect 228,112,384,320 --color 0000ff

say "ARGB live composition: open the replacement view at the closed window's final geometry"
frames_before=$(grep -c '"event":"frame_v2"' "$WORK/trace.jsonl" || true)
start_x11_log view2 --no-popup --argb-view 2 --main 240,140,360,280 \
    --exit-after-ms 60000
wait_for_line "$WORK/view2.jsonl" '"event":"argb_mapped".*"view":2'
wait_for_line "$WORK/view2.jsonl" '"event":"argb_paint"'
sleep 0.5
[ "$(grep -c '"event":"frame_v2"' "$WORK/trace.jsonl" || true)" -gt "${frames_before:-0}" ] ||
    fail "the replacement window delivered no public FRAME"
replacement_view_frame=$(capture 6)
$FRAME_CHECK window --ppm "$replacement_view_frame" --geometry 240,140,360,280 --view 2 \
    --background 0000ff

say "ARGB live composition: public v2 Surface/FRAME trace tied to the client windows"
$TRACE_CHECK live-composition --trace "$WORK/trace.jsonl" \
    --client-log "$WORK/view1.jsonl" --replacement-log "$WORK/view2.jsonl"
[ "$(grep -c '"event":"native_move_begin"' "$WORK/trace.jsonl" || true)" -eq 3 ] ||
    fail "expected exactly three move grabs (normal drag and two cancellations)"
[ "$(grep -c '"event":"native_move_end"' "$WORK/trace.jsonl" || true)" -eq 1 ] ||
    fail "the normal drag did not end exactly once"
[ "$(grep -c '"event":"native_move_cancel"' "$WORK/trace.jsonl" || true)" -eq 2 ] ||
    fail "the disappearing windows did not both cancel their moves"
[ "$(grep -c '"event":"native_move_rejected".*"reason":"serial"' "$WORK/trace.jsonl" || true)" -ge 2 ] ||
    fail "invalid or stale move requests were not both refused"
[ "$(grep -c '"event":"native_press_release"' "$WORK/trace.jsonl" || true)" -eq 4 ] ||
    fail "expected releases for the drag, two cancelled presses and native click"
grep -q '"event":"native_move_begin"' "$WORK/trace.jsonl" ||
    fail "no native move was started"

stop_driver
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"
end_session

say "ARGB live composition PASS"
