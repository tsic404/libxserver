#!/usr/bin/env sh
# TC-203, TC-204 (AC-123): an operator inspects the configured
# screen with the real xrandr client.
#
# One RANDR-only host: `xrandr --query` reports one connected X11-1 at (0,0)
# with the configured bounds and active mode, and exits 0.  Core-only restart:
# the query reports RANDR missing and fails.  RANDR restart with different
# dimensions: the new size appears.  Stopping the host makes the display
# unreachable.
set -eu

. "$(dirname "$0")/lib.sh"

setup_work xrandr-screen-inspection
say "RANDR screen inspection: RANDR-only host, xrandr --query"
start_parent
start_compositor --extensions=randr --width=1024 --height=600
start_wire
if xrandr --query >"$WORK/xrandr-randr.txt" 2>&1; then
    exit_status=0
else
    exit_status=$?
fi
[ "$exit_status" = 0 ] || fail "xrandr --query exited $exit_status"
grep -q "Screen 0: minimum 1024 x 600, current 1024 x 600, maximum 1024 x 600" \
    "$WORK/xrandr-randr.txt" || fail "xrandr bounds do not match the host setup"
grep -q "X11-1 connected" "$WORK/xrandr-randr.txt" ||
    fail "xrandr did not report the single connected X11-1 output"
grep -qE "X11-1 connected.*1024x600\+0\+0" "$WORK/xrandr-randr.txt" ||
    fail "xrandr did not place X11-1 at (0,0)"
grep -qE "^ +1024x600 .*\*" "$WORK/xrandr-randr.txt" ||
    fail "xrandr did not report the active 1024x600 mode"
wire_check xrandr-query
stop_compositor
end_session

say "RANDR screen inspection: core-only restart reports RANDR missing"
setup_work xrandr-screen-inspection-core
start_parent
start_compositor --extensions=core
start_wire
if xrandr --query >"$WORK/xrandr-core.txt" 2>&1; then
    fail "xrandr --query succeeded on the core-only host"
else
    exit_status=$?
fi
[ "$exit_status" != 0 ] || fail "xrandr --query did not fail on the core-only host"
grep -q "RandR extension missing" "$WORK/xrandr-core.txt" ||
    fail "xrandr did not report the missing RANDR extension"
stop_compositor
end_session

say "RANDR screen inspection: RANDR restart with different dimensions"
setup_work xrandr-screen-inspection-dims
start_parent
start_compositor --extensions=randr --width=800 --height=600
start_wire
xrandr --query >"$WORK/xrandr-dims.txt" 2>&1 || fail "xrandr --query failed after the restart"
grep -q "current 800 x 600" "$WORK/xrandr-dims.txt" ||
    fail "the restarted dimensions are not visible"
grep -qE "X11-1 connected.*800x600\+0\+0" "$WORK/xrandr-dims.txt" ||
    fail "the restarted output is not 800x600 at (0,0)"
wire_check xrandr-query
stop_compositor
end_session

if xdpyinfo >/dev/null 2>&1; then
    fail "the stopped host is still reachable"
fi

say "RANDR screen inspection PASS"
