#!/usr/bin/env sh
# TC-35 (AC-21): delayed presentation never blocks compositor recovery.
#
# The example holds delivered X frames for a fixed delay.  An X surface is
# unmapped and its client disconnects while the lease is still outstanding; the
# compositor must stay responsive to native input, return the lease as STALE
# when the reader finishes, and a fresh X connection must not resurrect the old
# surface.
set -eu

. "$(dirname "$0")/lib.sh"

setup_work delayed-presentation-recovery
say "delayed presentation recovery: nested session under weston $WORK"
start_parent
start_compositor --present-delay-ms 2000
start_native 20000
start_driver
start_x11 --no-popup --main 80,120,320,240 --main-color 0055cc \
    --exit-after-ms 900

wait_for_line "$WORK/x11.jsonl" '"event":"main_mapped"'
wait_for_line "$WORK/trace.jsonl" '"event":"frame_held"'
old_surface=$(sed -n 's/.*"event":"upsert","surface":\([0-9]*\).*/\1/p' \
    "$WORK/trace.jsonl" | head -1)
[ -n "$old_surface" ] || fail "no X surface identity was reported"

sleep 0.2
delayed_presentation_frame=$(capture 1)
"$EXDIR/ppm-check" "$delayed_presentation_frame" 120 160 000000 24 ||
    fail "a delayed frame was presented before its reader finished"
"$EXDIR/ppm-check" "$delayed_presentation_frame" 700 150 1f7a1f 24 ||
    fail "native content is missing while X presentation is delayed"

wait "$x11_pid" 2>/dev/null || true
wait_for_line "$WORK/trace.jsonl" '"event":"destroy"'
wait_for_line "$WORK/trace.jsonl" '"event":"lease_retired"'

say "delayed presentation recovery: native input works after the X surface disappeared, before the lease returns"
driver_send "motion 700 150"
sleep 0.2
driver_send "key 30 press"
driver_send "key 30 release"
wait_for_line "$WORK/trace.jsonl" '"event":"route","kind":"key","to":"native"'
wait_for_line "$WORK/native.jsonl" '"event":"key","keycode":30'
wait_for_line "$WORK/trace.jsonl" '"event":"frame_done".*"status":"STALE"'

say "delayed presentation recovery: a fresh X connection must not revive the retired surface"
start_x11 --no-popup --main 600,300,200,150 --main-color 22cc55 \
    --exit-after-ms 20000
count=0
while [ "$count" -lt 120 ]; do
    new_surface=$(sed -n 's/.*"event":"upsert","surface":\([0-9]*\).*/\1/p' \
        "$WORK/trace.jsonl" | sed -n '2p')
    [ -n "$new_surface" ] && break
    sleep 0.1
    count=$((count + 1))
done
[ -n "$new_surface" ] && [ "$new_surface" != "$old_surface" ] ||
    fail "reconnect reused the retired surface identity"
wait_for_line "$WORK/trace.jsonl" "\"event\":\"frame_attach\",\"surface\":$new_surface"
sleep 0.2
reconnected_frame=$(capture 2)
"$EXDIR/ppm-check" "$reconnected_frame" 650 350 22cc55 24 ||
    fail "the reconnected X client is not presented"
"$EXDIR/ppm-check" "$reconnected_frame" 120 160 000000 24 ||
    fail "the retired X surface returned after reconnect"

if sed -n '/"event":"destroy","surface":"'"$old_surface"'"/,$p' "$WORK/trace.jsonl" |
    grep -q '"event":"upsert","surface":'"$old_surface"'[,}]'; then
    fail "the retired surface identity was reused"
fi

stop_driver
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "leases were not reclaimed at teardown"

say "delayed presentation recovery PASS"
