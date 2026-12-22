#!/usr/bin/env sh
# TC-185 (AC-112): a real C client presents and reuses a damaged
# pixmap without display feedback.
#
# The host runs with `present` and `xfixes_damage`.  The probe negotiates
# XFIXES, DAMAGE, Generic Event Extension and Present, selects Idle and
# Complete, turns pixmap DAMAGE into an update region with Subtract, presents
# it, compares the window read-back with the host frame, reuses the pixmap
# after Idle, and issues NotifyMSC while the compositor still holds the leased
# frame.  A restart without `present` must remove both names.
set -eu

. "$(dirname "$0")/lib.sh"

build_probes

setup_work present-pixmap-damage
say "present pixmap DAMAGE: nested session under weston $WORK"
start_parent
start_compositor --extensions=xfixes-damage,present --present-delay-ms 600 \
    --width=400 --height=300
start_wire
for name in XFIXES DAMAGE Present "Generic Event Extension"; do
    has_extension "$name" || fail "$name is not advertised"
done

"$PROBE_BIN/present-probe" --log "$WORK/present.jsonl" --hold-ms 2000 \
    >"$WORK/present.out" 2>&1 &
probe_pid=$!
pids="$pids $probe_pid"
wait_for_line "$WORK/present.jsonl" '"event":"extensions"'

say "present pixmap DAMAGE: first present from the DAMAGE update region"
wait_for_line "$WORK/present.jsonl" '"serial":1'
count=0
while [ "$(grep -c '"event":"frame_attach"' "$WORK/trace.jsonl" || true)" -lt 1 ]; do
    sleep 0.1
    count=$((count + 1))
    [ "$count" -lt 100 ] || fail "the first presented frame never attached"
done
capture 1 >/dev/null
"$EXDIR/ppm-check" "$WORK/frames/frame-1.ppm" 15 15 3366cc 8 ||
    fail "the host frame does not show the presented background"
"$EXDIR/ppm-check" "$WORK/frames/frame-1.ppm" 40 40 ff8800 8 ||
    fail "the host frame does not show the presented rectangle"
wait_for_line "$WORK/present.jsonl" '"event":"readback","serial":1'
grep -q '"event":"readback","serial":1,"pixels":\["3366cc","ff8800"\]' \
    "$WORK/present.jsonl" || fail "the window read-back differs from the host frame"

say "present pixmap DAMAGE: reuse the pixmap after Idle"
wait_for_line "$WORK/present.jsonl" '"serial":2'
sleep 0.35
capture 2 >/dev/null
"$EXDIR/ppm-check" "$WORK/frames/frame-2.ppm" 15 15 3366cc 8 ||
    fail "NotifyMSC repainted the window before the held frame attached"
"$EXDIR/ppm-check" "$WORK/frames/frame-2.ppm" 40 40 ff8800 8 ||
    fail "NotifyMSC changed the presented rectangle"
count=0
while [ "$(grep -c '"event":"frame_attach"' "$WORK/trace.jsonl" || true)" -lt 2 ]; do
    sleep 0.1
    count=$((count + 1))
    [ "$count" -lt 100 ] || fail "the reused pixmap never attached"
done
capture 3 >/dev/null
"$EXDIR/ppm-check" "$WORK/frames/frame-3.ppm" 15 15 33cc66 8 ||
    fail "the reused pixmap is not in the host frame"
"$EXDIR/ppm-check" "$WORK/frames/frame-3.ppm" 40 40 33cc66 8 ||
    fail "the reused pixmap rectangle is stale"
wait_for_line "$WORK/present.jsonl" '"event":"readback","serial":2'
grep -q '"event":"readback","serial":2,"pixels":\["33cc66"\]' \
    "$WORK/present.jsonl" || fail "the reused window read-back differs"

wait_for_line "$WORK/present.jsonl" '"event":"notify_msc"'
if ! python3 - "$WORK/trace.jsonl" "$WORK/present.jsonl" <<'PY'
import json, re, sys

notify = None
for line in open(sys.argv[2]):
    event = json.loads(line)
    if event.get("event") == "notify_msc":
        notify = event["t_ms"]
assert notify is not None

held = []
attached = []
upserts = []
for line in open(sys.argv[1]):
    event = json.loads(line)
    if event.get("event") == "frame_held":
        held.append(event["t_ms"])
    elif event.get("event") == "frame_attach":
        attached.append(event["t_ms"])
    elif event.get("event") == "upsert":
        upserts.append(event["t_ms"])
assert held and held[-1] < notify, (held, notify)
assert attached and attached[-1] > notify, (attached, notify)
assert not [stamp for stamp in held if stamp > notify], (held, notify)
assert not [stamp for stamp in upserts if stamp > notify], (upserts, notify)
PY
then
    fail "NotifyMSC did not run while the presented frame was leased"
fi

wait_for_line "$WORK/present.jsonl" '"event":"exit"'
wait "$probe_pid" 2>/dev/null || true

say "present pixmap DAMAGE: wire evidence"
wire_check present
wait_for_line "$WORK/trace.jsonl" '"event":"destroy"'
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"
end_session

say "present pixmap DAMAGE: restart without present, both names absent"
setup_work present-pixmap-damage-nopresent
start_parent
start_compositor --extensions=xfixes-damage
start_wire
has_extension XFIXES || fail "XFIXES is not advertised"
has_extension DAMAGE || fail "DAMAGE is not advertised"
if has_extension Present; then
    fail "Present is advertised without the present bit"
fi
if has_extension "Generic Event Extension"; then
    fail "Generic Event Extension is advertised without the present bit"
fi
stop_compositor
end_session

say "present pixmap DAMAGE PASS"
