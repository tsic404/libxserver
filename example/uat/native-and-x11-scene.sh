#!/usr/bin/env sh
# TC-34 (AC-20): native and X11 surfaces share one real compositor scene.
#
# Opens a native Wayland toplevel and an X11 client through libxserver, places
# an override-redirect X popup above the X window, exercises an active pointer
# grab outside the popup, presses a compositor-global shortcut while X owns the
# seat, then ends the X session and returns focus to the native application.
# Captures a presented frame at each stage and keeps the focus/stacking trace.
set -eu

. "$(dirname "$0")/lib.sh"

setup_work native-and-x11-scene
say "native and X11 scene: nested session under weston $WORK"
start_parent
start_compositor
start_native 20000
start_x11 --main 80,120,320,240 --popup 200,220,160,120 \
    --main-color 0055cc --popup-color e61919 \
    --popup-delay-ms 900 --exit-after-ms 20000

wait_for_line "$WORK/x11.jsonl" '"event":"main_mapped"'
wait_for_line "$WORK/trace.jsonl" '"event":"upsert"'
wait_for_line "$WORK/native.jsonl" '"event":"configure"'

sleep 0.3
initial_scene_frame=$(capture 1)
"$EXDIR/ppm-check" "$initial_scene_frame" 120 160 0055cc 24 ||
    fail "X11 window is not visible in the first presented frame"
"$EXDIR/ppm-check" "$initial_scene_frame" 700 150 1f7a1f 24 ||
    fail "native window is not visible in the first presented frame"

wait_for_line "$WORK/x11.jsonl" '"event":"popup_mapped"'
sleep 0.4
popup_scene_frame=$(capture 2)
"$EXDIR/ppm-check" "$popup_scene_frame" 280 280 e61919 24 ||
    fail "override-redirect popup is not stacked above the X window"
"$EXDIR/ppm-check" "$popup_scene_frame" 120 160 0055cc 24 ||
    fail "X11 window disappeared under the popup"

say "native and X11 scene: popup click, grab, and release outside the popup"
start_driver
driver_send "motion 150 180"
sleep 0.3
driver_send "motion 280 280"
sleep 0.3
driver_send "button 1 press"
sleep 0.3
# Drag from the popup across the native toplevel and release there: an active
# grab must keep pointer motion and the release with X11 (AC-17).
driver_send "motion 700 150"
sleep 0.3
driver_send "button 1 release"
sleep 0.5
wait_for_line "$WORK/x11.jsonl" '"event":"grab","status":0'
wait_for_line "$WORK/x11.jsonl" '"event":"ungrab"'
grep -q '"event":"motion".*"root_x":700' "$WORK/x11.jsonl" ||
    fail "grab motion over the native surface did not reach X11"
grep -q '"event":"button","kind":"release".*"root_x":700' "$WORK/x11.jsonl" ||
    fail "the active grab did not route the release over the native surface to X11"
if grep -q '"event":"pointer_button"' "$WORK/native.jsonl"; then
    fail "the native client received a pointer button without a press"
fi

say "native and X11 scene: compositor shortcut and an ordinary key while X owns the seat"
driver_send "key 56 press"
driver_send "key 59 press"
driver_send "key 59 release"
driver_send "key 56 release"
driver_send "key 30 press"
driver_send "key 30 release"
wait_for_line "$WORK/trace.jsonl" '"event":"shortcut"'
wait_for_line "$WORK/x11.jsonl" '"keycode":38'
if grep -q '"event":"key".*"keycode":67' "$WORK/x11.jsonl"; then
    fail "the compositor shortcut key leaked into the X11 client"
fi

say "native and X11 scene: end the X session, focus must return to the native application"
kill -TERM "$x11_pid" 2>/dev/null || true
wait "$x11_pid" 2>/dev/null || true
wait_for_line "$WORK/trace.jsonl" '"event":"destroy"'
wait_for_line "$WORK/trace.jsonl" '"event":"seat","active":false'
wait_for_line "$WORK/native.jsonl" '"event":"focus","in":true'
grep -q '"event":"frame_done".*"status":"STALE"' "$WORK/trace.jsonl" ||
    fail "a delivered frame was not returned STALE after retirement (C-18)"

driver_send "motion 700 150"
sleep 0.2
driver_send "key 30 press"
driver_send "key 30 release"
wait_for_line "$WORK/native.jsonl" '"event":"key","keycode":30'

sleep 0.3
retired_x11_frame=$(capture 3)
"$EXDIR/ppm-check" "$retired_x11_frame" 700 150 1f7a1f 24 ||
    fail "native window lost after the X session ended"
"$EXDIR/ppm-check" "$retired_x11_frame" 120 160 000000 24 ||
    fail "the retired X11 surface is still presented"

grep -q '"event":"upsert".*"stacking":1' "$WORK/trace.jsonl" ||
    fail "no X stacking order was reported"
grep -q '"event":"seat","active":true' "$WORK/trace.jsonl" ||
    fail "the X seat was never activated"
grep -q '"event":"shortcut".*"routed":"compositor"' "$WORK/trace.jsonl" ||
    fail "the compositor shortcut was not recorded as compositor-routed"
grep -q '"event":"frame_attach"' "$WORK/trace.jsonl" ||
    fail "no X11 frame was presented"
grep -q '"event":"capture"' "$WORK/trace.jsonl" ||
    fail "no presented frame was captured"

stop_driver
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"

say "native and X11 scene PASS"
