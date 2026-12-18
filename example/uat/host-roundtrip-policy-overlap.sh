#!/usr/bin/env sh
# Shared XWM connection regression: while a host XWM round trip awaits its
# reply, a policy WINDOW_REQUEST arrives; the outer reply and the policy
# query's reply must both be consumed, and the same connection must still
# perform a later host operation.
set -eu

. "$(dirname "$0")/lib.sh"

setup_work host-roundtrip-policy-overlap
say "host roundtrip/policy overlap: nested session under weston $WORK"
start_parent
start_compositor --profiles=core_modern,xwm_icccm_ewmh \
    --max-pending-events=1 --max-windows=2 --host-pump-delay-ms=1200
wait_for_line "$WORK/trace.jsonl" '"event":"ready".*"abi":2'
wait_for_line "$WORK/trace.jsonl" '"event":"host_xwm".*"status":"OK".*"role":"XWM"'

start_driver
start_x11 --no-popup --main 80,120,320,240 --main-color 0055cc \
    --protocols delete-window --exit-after-ms 30000
wait_for_line "$WORK/x11.jsonl" '"event":"main_mapped"'
wait_for_line "$WORK/trace.jsonl" '"event":"upsert".*"width":320,"height":240'
sleep 0.2

# Client B connects and creates its window but delays MapWindow long enough
# to land inside A's first host XWM round trip after the click below.
start_x11_log x11-b --no-popup --main 560,120,240,180 --main-color 22aa66 \
    --protocols delete-window --exit-after-ms 30000 --map-delay-ms 800
wait_for_line "$WORK/x11-b.jsonl" '"event":"setup"'

driver_send "motion 150 240"
sleep 0.1
driver_send "button 1 press"
wait_for_line "$WORK/trace.jsonl" '"event":"host_pump_delay","phase":"begin"'
wait_for_line "$WORK/x11-b.jsonl" '"event":"main_mapped"'
driver_send "button 1 release"

wait_for_line "$WORK/trace.jsonl" '"event":"host_focus".*"status":"OK"'
wait_for_line "$WORK/trace.jsonl" '"event":"upsert".*"width":240,"height":180'

# A later host focus on B proves the shared XWM connection still works.
driver_send "motion 650 180"
sleep 0.2
driver_send "button 1 press"
sleep 0.2
driver_send "button 1 release"
count=0
while [ "$count" -lt 120 ]; do
    focuses=$(grep -c '"event":"host_focus".*"status":"OK"' "$WORK/trace.jsonl" || true)
    [ "${focuses:-0}" -ge 2 ] && break
    sleep 0.1
    count=$((count + 1))
done
[ "${focuses:-0}" -ge 2 ] || fail "the same XWM connection did not focus B"
sleep 0.5

stop_driver
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"

python3 "$EXDIR/uat/check-host-roundtrip.py" \
    --trace "$WORK/trace.jsonl" --a-log "$WORK/x11.jsonl" \
    --b-log "$WORK/x11-b.jsonl"

say "host roundtrip/policy overlap PASS (evidence: $WORK)"
