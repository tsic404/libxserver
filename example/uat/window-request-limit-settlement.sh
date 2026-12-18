#!/usr/bin/env sh
# Window-request limit settlement UAT: a drained XSV_V2_LIMIT retry is
# rejected with the original request ID without blocking the next managed
# window.  N=1, W=2, core_modern,xwm_icccm_ewmh, GPU profiles off.
set -eu

. "$(dirname "$0")/lib.sh"

setup_work xwm-limit-settlement
say "window request limit settlement: nested ABI v2 host under weston $WORK"
[ -x "$EXDIR/xsv-compositor" ] || fail "build example/xsv-compositor first"
[ -x "$EXDIR/batch-map-client" ] || fail "build example/batch-map-client first"

{
    echo "profiles=core_modern,xwm_icccm_ewmh"
    echo "max_pending_events=1"
    echo "max_windows=2"
    echo "width=$WIDTH height=$HEIGHT"
    echo "wayland_socket=xsv-example"
    echo "x11_socket=$X_SOCKET"
    echo "entry=host authenticated X11 endpoint (MIT-MAGIC-COOKIE-1)"
    ldd "$EXDIR/xsv-compositor" | grep libxserver || true
    sha256sum "$EXDIR/xsv-compositor" /usr/lib/libxserver.so 2>/dev/null || true
} >"$WORK/config.txt"

start_parent
start_compositor --profiles=core_modern,xwm_icccm_ewmh \
    --max-pending-events=1 --max-windows=2
wait_for_line "$WORK/trace.jsonl" '"event":"ready".*"abi":2'
wait_for_line "$WORK/trace.jsonl" '"event":"host_xwm".*"status":"OK".*"role":"XWM"'
say "window request limit settlement: host ready with role XWM and N=1 W=2"

XDG_RUNTIME_DIR="$RUNTIME" "$EXDIR/batch-map-client" \
    --socket "$X_SOCKET" --cookie "$COOKIE" --log "$WORK/client.jsonl" \
    --hold-ms 30000 --oversized-configure >"$WORK/client.out" 2>"$WORK/client.err" &
client_pid=$!
pids="$pids $client_pid"
wait_for_line "$WORK/client.jsonl" '"event":"verified".*"mode":"limit_settlement"'

python3 "$EXDIR/uat/check-limit-settlement.py" \
    --trace "$WORK/trace.jsonl" --client-log "$WORK/client.jsonl"

kill -TERM "$client_pid" 2>/dev/null || true
wait "$client_pid" 2>/dev/null || true
sleep 0.2
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"

say "window request limit settlement PASS (evidence: $WORK)"
