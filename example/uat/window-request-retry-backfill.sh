#!/usr/bin/env sh
# Retry readback must not confuse a DESTROY event queued during its pump with a
# persistent pixel-budget refusal: after the readback re-drains, A/B still map in
# FIFO order.  C is an already-mapped connection closed during that readback.
set -eu

. "$(dirname "$0")/lib.sh"

setup_work xwm-retry-backfill
say "window request retry backfill: nested ABI v2 host under weston $WORK"
start_parent
start_compositor --profiles=core_modern,xwm_icccm_ewmh \
    --max-pending-events=1 --max-windows=4 --host-pump-delay-ms=800
wait_for_line "$WORK/trace.jsonl" '"event":"ready".*"abi":2'
wait_for_line "$WORK/trace.jsonl" '"event":"host_xwm".*"status":"OK".*"role":"XWM"'

start_driver
start_x11_log x11-c --no-popup --main 680,320,200,120 --main-color 8844cc \
    --exit-after-ms 30000
c_pid=$x11_pid
wait_for_line "$WORK/x11-c.jsonl" '"event":"main_mapped"'
wait_for_line "$WORK/trace.jsonl" '"event":"upsert".*"x":680,"y":320'
sleep 0.2

# Activate the X seat by clicking C so the host XWM pump uses its UAT delay.
driver_send "motion 760 380"
sleep 0.1
driver_send "button 1 press"
sleep 0.2
driver_send "button 1 release"
wait_for_line "$WORK/trace.jsonl" '"event":"host_focus".*"status":"OK"'
base=$(grep -c '"event":"host_pump_delay","phase":"begin"' "$WORK/trace.jsonl" || true)
target=$((base + 2))

XDG_RUNTIME_DIR="$RUNTIME" "$EXDIR/batch-map-client" \
    --socket "$X_SOCKET" --cookie "$COOKIE" --log "$WORK/client.jsonl" \
    --hold-ms 30000 --allow-other-children \
    >"$WORK/client.out" 2>"$WORK/client.err" &
client_pid=$!
pids="$pids $client_pid"

# The second delay after baseline is the pending head's retry readback.  Close
# C during that sleep so XWM dispatch queues DESTROY(C) while ABI events are
# suppressed; the implementation must re-drain before deciding the retry.
count=0
while [ "$count" -lt 200 ]; do
    begins=$(grep -c '"event":"host_pump_delay","phase":"begin"' "$WORK/trace.jsonl" || true)
    [ "${begins:-0}" -ge "$target" ] && break
    sleep 0.05
    count=$((count + 1))
done
[ "${begins:-0}" -ge "$target" ] ||
    fail "the pending retry readback did not start its pump delay"
kill -TERM "$c_pid" 2>/dev/null || true
wait "$c_pid" 2>/dev/null || true

wait_for_line "$WORK/client.jsonl" '"event":"verified"'
sleep 0.4

kill -TERM "$client_pid" 2>/dev/null || true
wait "$client_pid" 2>/dev/null || true
sleep 0.2
stop_driver
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"

python3 "$EXDIR/uat/check-request-retry-backfill.py" \
    --trace "$WORK/trace.jsonl" --client-log "$WORK/client.jsonl" \
    --c-log "$WORK/x11-c.jsonl"

say "window request retry backfill PASS (evidence: $WORK)"
