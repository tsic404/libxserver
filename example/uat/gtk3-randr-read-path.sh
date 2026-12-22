#!/usr/bin/env sh
# TC-205 (AC-124): the GTK3 probe maps and draws through the RANDR
# read path.
#
# The host runs with `xkb` and `randr`; the wire log must show RANDR 1.6
# negotiation, monitor/resource/CRTC/output reads, an absent EDID property and
# the X11-1 monitor name lookup.  The frame carries the probe content and the
# close retires the surface.
set -eu

. "$(dirname "$0")/lib.sh"

REFERENCE="$REPO/docs/probes/real-extension-requests/sessions/gtk3-xvfb-all.trace"
REFERENCE_CORE="$REPO/docs/probes/real-extension-requests/sessions/gtk3-all-extensions-denied.trace"
build_probes

setup_work gtk3-randr-read-path
say "GTK3 RANDR read path: nested session under weston $WORK"
start_parent
start_compositor --extensions=xkb,randr
start_wire
has_extension XKEYBOARD || fail "XKEYBOARD is not advertised"
has_extension RANDR || fail "RANDR is not advertised by the xkb+randr profile"
start_gtk_probe 15000

sleep 0.5
frame=$(capture 1)
"$EXDIR/ppm-check" "$frame" 10 10 1a80cc 24 ||
    fail "the GTK probe background is not in the presented frame"
"$EXDIR/ppm-check" "$frame" 80 60 e6331a 24 ||
    fail "the GTK probe rectangle is not in the presented frame"

say "GTK3 RANDR read path: RANDR 1.6 negotiation and static reads"
wire_check gtk-xrandr --reference "$REFERENCE" "$REFERENCE_CORE"
grep -q "RANDR" "$WORK/wire.log" || fail "no RANDR traffic was recorded"

say "GTK3 RANDR read path: close the probe and confirm surface retirement"
stop_probe
sleep 0.3
retired_gtk_frame=$(capture 2)
"$EXDIR/ppm-check" "$retired_gtk_frame" 10 10 000000 8 ||
    fail "the retired GTK surface is still presented"
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"
end_session

say "GTK3 RANDR read path PASS"
