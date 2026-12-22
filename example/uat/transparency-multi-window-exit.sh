#!/usr/bin/env sh
# ARGB transparency: multi-window exit (U).
#
# One authenticated X11 connection opens two distinguishable transparent
# top-levels over different regions of the native blue background.  The client
# exits normally; both full footprints must return to the background without
# moving the pointer or restarting the host.  A replacement window opened from
# the same launch path must show only its own content and the other region must
# stay background.
set -eu

. "$(dirname "$0")/lib.sh"

FRAME_CHECK="python3 $EXDIR/uat/check-transparency-frame.py"
TRACE_CHECK="python3 $EXDIR/uat/check-transparency-trace.py"

setup_work transparency-multi-window-exit
say "ARGB multi-window exit: nested ABI v2 session under weston $WORK"
start_parent
start_compositor --profiles=core_modern,render_argb --x11-above-native \
    --width=1024 --height=600 --native-x=0 --native-y=0
wait_for_line "$WORK/trace.jsonl" '"event":"ready".*"abi":2'
wait_for_line "$WORK/trace.jsonl" '"event":"host_xwm".*"status":"OK"'

say "ARGB multi-window exit: solid blue native background over the whole output"
start_native_window background 60000 --width=1024 --height=600 --color=0066ff

say "ARGB multi-window exit: one X11 connection opens two transparent top-levels"
start_x11_log pair --no-popup --argb-view 1 --main 120,120,256,192 \
    --argb-second 600,320,256,192 --exit-after-ms 60000
wait_for_line "$WORK/pair.jsonl" '"event":"argb_mapped".*"view":1'
wait_for_line "$WORK/pair.jsonl" '"event":"argb_mapped".*"view":2'
wait_for_line "$WORK/trace.jsonl" '"event":"upsert".*"abi":2.*"x":120,"y":120'
wait_for_line "$WORK/trace.jsonl" '"event":"upsert".*"abi":2.*"x":600,"y":320'
sleep 0.4
both_windows_frame=$(capture 1)
$FRAME_CHECK window --ppm "$both_windows_frame" --geometry 120,120,256,192 --view 1 \
    --background 0066ff
$FRAME_CHECK window --ppm "$both_windows_frame" --geometry 600,320,256,192 --view 2 \
    --background 0066ff

say "ARGB multi-window exit: the client exits normally; both full footprints return to blue"
kill -TERM "$x11_pid" 2>/dev/null || true
wait "$x11_pid" 2>/dev/null || true
count=0
while [ "$count" -lt 120 ]; do
    destroyed=$(grep -c '"event":"destroy","abi":2' "$WORK/trace.jsonl" || true)
    [ "${destroyed:-0}" -ge 2 ] && break
    sleep 0.1
    count=$((count + 1))
done
[ "${destroyed:-0}" -ge 2 ] || fail "the client's two surfaces did not retire"
sleep 0.3
kill -0 "$compositor_pid" 2>/dev/null || fail "the host restarted or died"
retired_pair_frame=$(capture 2)
# Full retired footprints include the host chrome ring: 12 px sides and
# bottom, 28 px title strip above each client interior.
$FRAME_CHECK background --ppm "$retired_pair_frame" --rect 108,92,280,232 --color 0066ff
$FRAME_CHECK background --ppm "$retired_pair_frame" --rect 588,292,280,232 --color 0066ff

say "ARGB multi-window exit: replacement window from the same launch path"
frames_before=$(grep -c '"event":"frame_v2"' "$WORK/trace.jsonl" || true)
start_x11_log replacement --no-popup --argb-view 2 --main 120,120,256,192 \
    --exit-after-ms 60000
wait_for_line "$WORK/replacement.jsonl" '"event":"argb_mapped".*"view":2'
wait_for_line "$WORK/replacement.jsonl" '"event":"argb_paint"'
sleep 0.5
[ "$(grep -c '"event":"frame_v2"' "$WORK/trace.jsonl" || true)" -gt "${frames_before:-0}" ] ||
    fail "the replacement window delivered no public FRAME"
replacement_window_frame=$(capture 3)
$FRAME_CHECK window --ppm "$replacement_window_frame" --geometry 120,120,256,192 --view 2 \
    --background 0066ff
# The other window's former footprint must remain background: no reappearance
# of its old content while the replacement is mapped.
$FRAME_CHECK background --ppm "$replacement_window_frame" --rect 588,292,280,232 --color 0066ff

say "ARGB multi-window exit: per-window Surface/FRAME/DESTROY trace"
[ "$(grep -c '"event":"ready"' "$WORK/trace.jsonl" || true)" -eq 1 ] ||
    fail "the host was restarted"
$TRACE_CHECK multi-window-exit --trace "$WORK/trace.jsonl" \
    --client-log "$WORK/pair.jsonl" --replacement-log "$WORK/replacement.jsonl"

stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"
end_session

say "ARGB multi-window exit PASS"
