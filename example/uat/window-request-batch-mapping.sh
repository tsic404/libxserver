#!/usr/bin/env sh
# X02 real batch mapping (U): an independent X11 client on the nested host.
#
# The G4 compositor runs as an ABI major 2 host with `core_modern` and
# `xwm_icccm_ewmh` selected, N=1 and W=2, and no GPU profile.  The host's
# authenticated XWM-role connection owns WM_S0, _NET_WM_CM_S0, the seven
# protected root properties and root SubstructureRedirect.  An independent
# client connects through the host's authenticated X11 endpoint, creates
# exactly two distinguishable managed top-levels A and B, and sends one
# MapSubwindows(root).  The host must deliver both WINDOW_REQUESTs in stack
# order, drain/retry the first with its original request ID when
# xsv_resolve_window_v2 answers XSV_V2_LIMIT, accept both, and emit both
# UPSERT notifications.  After both MapNotify events arrive without another
# client write, the client queries the tree, geometry and window attributes.
set -eu

. "$(dirname "$0")/lib.sh"

setup_work xwm-batch-mapping
say "X02 batch mapping: nested ABI v2 host under weston $WORK"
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
say "X02 batch mapping: host ready with role XWM and N=1 W=2"

XDG_RUNTIME_DIR="$RUNTIME" "$EXDIR/batch-map-client" \
    --socket "$X_SOCKET" --cookie "$COOKIE" --log "$WORK/client.jsonl" \
    --hold-ms 30000 >"$WORK/client.out" 2>"$WORK/client.err" &
client_pid=$!
pids="$pids $client_pid"
wait_for_line "$WORK/client.jsonl" '"event":"verified"'

frame=$(capture 1)
"$EXDIR/ppm-check" "$frame" 180 180 cc2233 40 ||
    fail "window A is not presented in the captured frame"
"$EXDIR/ppm-check" "$frame" 460 230 22aa66 40 ||
    fail "window B is not presented in the captured frame"
say "X02 batch mapping: both windows appear in the captured frame"

python3 "$EXDIR/uat/check-batch-map.py" \
    --trace "$WORK/trace.jsonl" --client-log "$WORK/client.jsonl"

kill -TERM "$client_pid" 2>/dev/null || true
wait "$client_pid" 2>/dev/null || true
sleep 0.2
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"

say "X02 batch mapping PASS (evidence: $WORK)"
