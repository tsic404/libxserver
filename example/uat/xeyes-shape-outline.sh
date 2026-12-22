#!/usr/bin/env sh
# TC-70 (native xeyes UAT / AC-43): the default SHAPE outline.
#
# A real xeyes 1.3.1 runs on a real display with only SHAPE selected and its
# render/present paths disabled.  The carrier checks the pre-map
# Mask(Set,Bounding) with zero offsets, a child Expose before the first
# depth-24 arc fill, a nonempty Bounding region with cut-outs read from another
# connection, pupil movement on host pointer motion, surface retirement and
# zero X errors.
set -eu

. "$(dirname "$0")/lib.sh"

build_probes

setup_work xeyes-shape-outline
say "xeyes SHAPE outline: nested session under weston $WORK"
start_parent
start_compositor --extensions=shape --width=800 --height=600
start_wire
has_extension SHAPE || fail "SHAPE is not advertised"
[ "$(DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" xdpyinfo | sed -n 's/^number of extensions: *//p')" = 1 ] ||
    fail "the shape-only profile advertises more than SHAPE"

env -u RESOURCE_MANAGER LC_ALL=C LANG=C DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" \
    xeyes +render +present >"$WORK/xeyes.out" 2>&1 &
xeyes_pid=$!
pids="$pids $xeyes_pid"
wait_for_line "$WORK/trace.jsonl" '"event":"upsert"'
wait_for_line "$WORK/wire.log" 'SHAPE minor=2'

shaped_window=$(python3 - "$WORK/wire.log" <<'PY'
import re, sys
for line in open(sys.argv[1]):
    if "SHAPE minor=2" in line:
        hexdata = re.search(r"hex=([0-9a-f]+)", line).group(1)
        print(hex(int.from_bytes(bytes.fromhex(hexdata)[8:12], "little")))
        break
PY
)
[ -n "$shaped_window" ] || fail "could not read the shaped window id from the wire"

say "xeyes SHAPE outline: read the Bounding region from another connection"
"$PROBE_BIN/shape-inspect" "$shaped_window" >"$WORK/shape.json" ||
    fail "the shape inspector failed"
python3 - "$WORK/shape.json" <<'PY' || fail "the Bounding region is not a nonempty shape with cut-outs"
import json, sys
shape = json.load(open(sys.argv[1]))
assert shape["event"] == "shape", shape
assert shape["bounding_shaped"] == 1, shape
assert shape["rectangles"] > 0, shape
assert 0 < shape["covered"] < shape["extents"], shape
PY

capture 1 >/dev/null
"$EXDIR/ppm-check" "$WORK/frames/frame-1.ppm" 20 50 ffffff 8 ||
    fail "the eye interior is not white in the first frame"
"$EXDIR/ppm-check" "$WORK/frames/frame-1.ppm" 75 50 000000 8 ||
    fail "the cut-out between the eyes is not black"
"$EXDIR/ppm-check" "$WORK/frames/frame-1.ppm" 5 5 000000 8 ||
    fail "pixels outside the shape are not black"

say "xeyes SHAPE outline: host pointer motion moves the pupils"
start_driver
query_before=$(grep -c "op38" "$WORK/wire.log" || true)
driver_send "motion 40 50"
wait_for_line "$WORK/trace.jsonl" '"event":"seat","active":true'
sleep 0.5
capture 2 >/dev/null
"$EXDIR/ppm-check" "$WORK/frames/frame-2.ppm" 20 50 ffffff 8 ||
    fail "the left eye interior is not white"
driver_send "motion 110 50"
sleep 0.5
capture 3 >/dev/null
"$EXDIR/ppm-check" "$WORK/frames/frame-3.ppm" 20 50 ffffff 8 ||
    fail "the left eye interior is not white after the second motion"
"$EXDIR/ppm-check" "$WORK/frames/frame-3.ppm" 75 50 000000 8 ||
    fail "the cut-out between the eyes is not black after motion"
if ! python3 - "$WORK/frames/frame-2.ppm" "$WORK/frames/frame-3.ppm" <<'PY'
import sys

def load(path):
    data = open(path, "rb").read().split(b"\n", 3)
    width, height = map(int, data[1].split())
    return width, height, data[3]

width, height, first = load(sys.argv[1])
_, _, second = load(sys.argv[2])
changed = 0
for y in range(height):
    for x in range(width):
        index = (y * width + x) * 3
        if first[index:index + 3] != second[index:index + 3]:
            changed += 1
assert changed > 100, changed
PY
then
    fail "the pupils did not move between the two pointer positions"
fi
query_after=$(grep -c "op38" "$WORK/wire.log" || true)
[ "$query_after" -gt "$query_before" ] ||
    fail "pointer motion did not trigger QueryPointer"

say "xeyes SHAPE outline: mask, Expose order and zero errors"
wire_check xeyes

say "xeyes SHAPE outline: close the client and observe surface retirement"
kill -TERM "$xeyes_pid" 2>/dev/null || true
wait "$xeyes_pid" 2>/dev/null || true
wait_for_line "$WORK/trace.jsonl" '"event":"destroy"'
sleep 0.3
capture 4 >/dev/null
"$EXDIR/ppm-check" "$WORK/frames/frame-4.ppm" 20 50 000000 8 ||
    fail "the retired xeyes surface is still presented"
stop_driver
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"
end_session

say "xeyes SHAPE outline PASS"
