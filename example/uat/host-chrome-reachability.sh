#!/usr/bin/env sh
# Host chrome reachability on the real nested host (C-167, AC-173, TC-280/352).
#
# A mapped root child created by core CreateWindow at x=0,y=0 is made viewable
# with MapWindow.  Its C-16 UPSERT rectangle is the root-space oracle for the
# close and left-resize natural rectangles; the chrome_layout trace records
# both natural and final hit rectangles.  The visible controls must remain
# wholly on the 1024x600 output and resize or close that same window, including
# when each natural rectangle falls outside an output edge.
set -eu

. "$(dirname "$0")/lib.sh"

setup_work host-chrome-reachability
say "host chrome reachability: nested session under weston $WORK"
start_parent
start_compositor --extensions=core
start_driver

start_x11_log origin --no-popup --main 0,0,240,180 --main-color 0055cc \
    --protocols delete-window --exit-after-ms 30000
wait_for_line "$WORK/origin.jsonl" '"event":"main_mapped"'
wait_for_line "$WORK/trace.jsonl" \
    '"event":"chrome_layout".*"window":\[0,0,240,180\].*"close_natural":\[216,-24,24,24\].*"close":\[216,0,24,24\].*"left_resize_natural":\[-24,156,24,24\].*"left_resize":\[0,156,24,24\].*"visible":true'

say "host chrome reachability: (0,0) left-resize control resizes the same window"
driver_send "motion 12 168"
sleep 0.2
driver_send "button 1 press"
sleep 0.2
driver_send "motion 72 168"
sleep 0.4
driver_send "button 1 release"
sleep 0.4
wait_for_line "$WORK/origin.jsonl" '"event":"configure_notify".*"width":300,"height":180'
wait_for_line "$WORK/origin.jsonl" '"event":"repaint".*"width":300,"height":180'
grep -q '"event":"host_resize".*"width":300,"height":180.*"status":"OK"' "$WORK/trace.jsonl" ||
    fail "the (0,0) left-resize control did not resize the intended window"
wait_for_line "$WORK/trace.jsonl" \
    '"event":"chrome_layout".*"window":\[0,0,300,180\].*"close":\[276,0,24,24\].*"left_resize":\[0,156,24,24\].*"visible":true'

say "host chrome reachability: (0,0) close control retires its window"
driver_send "motion 288 12"
sleep 0.2
driver_send "button 1 press"
sleep 0.2
driver_send "button 1 release"
sleep 0.4
wait_for_line "$WORK/trace.jsonl" '"event":"host_close".*"result":"ROUTED"'
wait_for_line "$WORK/origin.jsonl" '"event":"normal_close"'
wait "$x11_pid" 2>/dev/null || true
kill -0 "$compositor_pid" 2>/dev/null ||
    fail "the nested session did not survive the close control"

say "host chrome reachability: right/bottom-edge controls translate onto the output"
start_x11_log edge --no-popup --main 840,420,240,200 --main-color 22cc55 \
    --protocols delete-window --exit-after-ms 30000
wait_for_line "$WORK/edge.jsonl" '"event":"main_mapped"'
wait_for_line "$WORK/trace.jsonl" \
    '"event":"chrome_layout".*"window":\[840,420,240,200\].*"close_natural":\[1056,396,24,24\].*"close":\[1000,420,24,24\].*"left_resize_natural":\[816,596,24,24\].*"left_resize":\[840,576,24,24\].*"visible":true'

driver_send "motion 852 588"
sleep 0.2
driver_send "button 1 press"
sleep 0.2
driver_send "motion 812 588"
sleep 0.4
driver_send "button 1 release"
sleep 0.4
wait_for_line "$WORK/edge.jsonl" '"event":"configure_notify".*"width":200,"height":200'
wait_for_line "$WORK/edge.jsonl" '"event":"repaint".*"width":200,"height":200'
grep -q '"event":"host_resize".*"width":200,"height":200.*"status":"OK"' "$WORK/trace.jsonl" ||
    fail "the right/bottom-edge left-resize control did not resize the intended window"
wait_for_line "$WORK/trace.jsonl" \
    '"event":"chrome_layout".*"window":\[840,420,200,200\].*"close":\[1000,420,24,24\].*"left_resize":\[840,576,24,24\].*"visible":true'

driver_send "motion 1012 432"
sleep 0.2
driver_send "button 1 press"
sleep 0.2
driver_send "button 1 release"
sleep 0.4
wait_for_line "$WORK/trace.jsonl" '"event":"host_close".*"result":"ROUTED"'
wait_for_line "$WORK/edge.jsonl" '"event":"normal_close"'
wait "$x11_pid" 2>/dev/null || true
kill -0 "$compositor_pid" 2>/dev/null ||
    fail "the nested session did not survive the edge close control"

stop_driver
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"

say "host chrome reachability PASS"
