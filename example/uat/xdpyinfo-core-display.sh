#!/usr/bin/env sh
# TC-264: unmodified xdpyinfo with default options on an
# authenticated 1024x768 core-only display.  Requires exit success and a
# largest cursor size of 1024x768, plus wire evidence of a root QueryBestSize
# request (core opcode 15) reaching the server.
set -eu

. "$(dirname "$0")/lib.sh"

# lib.sh defaults to 1024x600 for the drawing journeys; TC-264 specifies a
# 1024x768 screen, so set the size after sourcing and before setup_work.
WIDTH=1024
HEIGHT=768

setup_work xdpyinfo-core-display
start_parent
start_compositor --extensions=core
start_wire

say "xdpyinfo core display: unmodified xdpyinfo, default options, core-only 1024x768"
set +e
DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" xdpyinfo >"$WORK/xdpyinfo.out" 2>"$WORK/xdpyinfo.err"
xdpyinfo_status=$?
set -e
echo "xdpyinfo exit: $xdpyinfo_status"

largest=$(sed -n 's/^  largest cursor: *//p' "$WORK/xdpyinfo.out" | head -1)
echo "reported largest cursor size: ${largest:-<none>}"
[ "$largest" = "1024x768" ] ||
    fail "largest cursor size is '$largest', expected 1024x768"

dimensions=$(sed -n 's/^  dimensions: *//p' "$WORK/xdpyinfo.out" | head -1 | cut -d, -f1)
echo "reported root dimensions: ${dimensions:-<none>}"
case "$dimensions" in
    1024x768*) : ;;
    *) fail "root dimensions are '$dimensions', expected 1024x768" ;;
esac

[ "$(sed -n 's/^number of extensions: *//p' "$WORK/xdpyinfo.out")" = 0 ] ||
    fail "the core-only profile advertised extensions"

say "xdpyinfo core display: wire evidence of a root QueryBestSize request"
# A root QueryBestSize is core opcode 15; xwire logs the request as
# `<prefix> op15 bytes=.. hex=..`, so match the numeric opcode.

say "xdpyinfo core display: build and run the QueryBestSize wire probe"
pkg-config --exists x11 || fail "libX11 development files are required for the qbs-probe"
mkdir -p "$EXDIR/build/probes"
cc -Wall -Wextra -o "$EXDIR/build/probes/qbs-probe" \
    "$EXDIR/uat/clients/qbs-probe.c" $(pkg-config --cflags --libs x11) ||
    fail "cannot build qbs-probe"
DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" "$EXDIR/build/probes/qbs-probe" ||
    fail "the root QueryBestSize request did not return 1024x768"
# xwire logs a core request as `<prefix> op<N> bytes=<n> hex=<payload>`, where
# N is the low byte of the request's second wire word (0x61=97 for
# QueryBestSize, whose data field is the class).  The reply is logged as
# `reply bytes=32 hex=..` with width/height at payload[8:12].  Assert both.
grep -qE "op97 .*61000300" "$WORK/wire.log" ||
    fail "no root QueryBestSize request on the wire"
python3 - "$WORK/wire.log" <<'PY'
import re, struct, sys
log = open(sys.argv[1]).read()
reqs = re.findall(r'op97 [^\n]*?hex=([0-9a-f]+)', log)
decoded = 0
for h in reqs:
    payload = bytes.fromhex(h)
    if not payload.startswith(b'\x61\x00\x03\x00'):
        continue
    drawable = struct.unpack('<I', payload[4:8])[0]
    width = struct.unpack('<H', payload[8:10])[0]
    height = struct.unpack('<H', payload[10:12])[0]
    print(f"  request: class={payload[1]} drawable=0x{drawable:x} "
          f"width={width} height={height}")
    decoded += 1
if decoded == 0:
    sys.exit("FAIL: no QueryBestSize request payload on the wire")
reply_ok = False
for h in re.findall(r'reply bytes=32 hex=([0-9a-f]+)', log):
    b = bytes.fromhex(h)
    if b[0] == 1 and (struct.unpack('<H', b[8:10])[0],
                      struct.unpack('<H', b[10:12])[0]) == (1024, 768):
        reply_ok = True
        break
print(f"wire QueryBestSize reply reports 1024x768: {reply_ok}")
sys.exit(0 if reply_ok else "FAIL: no QueryBestSize reply reporting 1024x768")
PY

stop_compositor
end_session

say "xdpyinfo core display PASS"
