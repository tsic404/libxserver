#!/usr/bin/env sh
# TC-161, TC-255: a real GTK3 X11 client on the libxserver headless
# host with only `xkb` selected.
#
# Maps the probe, activates the seat, gives the probe X focus, injects keycode
# 38 and Shift+38, and checks the GTK keys and the presented frame.  Then
# deactivates the seat, closes the probe and checks surface retirement.  The
# wire log is compared with the frozen GTK3 Xvfb reference for core request and
# error forms.  Finally restarts core-only and confirms XKEYBOARD is absent.
set -eu

. "$(dirname "$0")/lib.sh"

# The all-extension run fixes the XKB startup order; the all-extensions-denied
# run fixes the core-only drawing fallback the xkb-only profile selects.
REFERENCE="$REPO/docs/probes/real-extension-requests/sessions/gtk3-xvfb-all.trace"
REFERENCE_CORE="$REPO/docs/probes/real-extension-requests/sessions/gtk3-all-extensions-denied.trace"
build_probes

setup_work gtk3-keys-under-xkb
say "GTK3 keys under XKB: nested session under weston $WORK"
start_parent
start_compositor --extensions=xkb
start_wire
has_extension XKEYBOARD || fail "XKEYBOARD is not advertised with the xkb profile"
if has_extension RANDR; then
    fail "RANDR is advertised by the xkb-only profile"
fi
start_native 20000
start_gtk_probe 20000

sleep 0.4
initial_gtk_frame=$(capture 1)
"$EXDIR/ppm-check" "$initial_gtk_frame" 10 10 1a80cc 24 ||
    fail "the GTK probe background is not in the presented frame"
"$EXDIR/ppm-check" "$initial_gtk_frame" 80 60 e6331a 24 ||
    fail "the GTK probe rectangle is not in the presented frame"

say "GTK3 keys under XKB: activate the seat and give the probe X focus"
start_driver
driver_send "motion 100 100"
sleep 0.3
driver_send "button 1 press"
sleep 0.2
driver_send "button 1 release"
wait_for_line "$WORK/trace.jsonl" '"event":"seat","active":true'
kill -USR1 "$probe_pid"
wait_for_line "$WORK/gtk.jsonl" '"event":"refocus"'
sleep 0.3
grep -q '"event":"key"' "$WORK/gtk.jsonl" && fail "keys arrived before injection"

say "GTK3 keys under XKB: inject keycode 38 and Shift+38"
driver_send "key 30 press"
sleep 0.2
driver_send "key 30 release"
sleep 0.3
driver_send "key 42 press"
sleep 0.2
driver_send "key 30 press"
sleep 0.2
driver_send "key 30 release"
sleep 0.2
driver_send "key 42 release"
sleep 0.5

wait_for_line "$WORK/gtk.jsonl" '"name":"a"'
wait_for_line "$WORK/gtk.jsonl" '"name":"A"'
press_a=$(grep -c '"state":"press".*"name":"a"' "$WORK/gtk.jsonl" || true)
release_a=$(grep -c '"state":"release".*"name":"a"' "$WORK/gtk.jsonl" || true)
press_A=$(grep -c '"state":"press".*"name":"A"' "$WORK/gtk.jsonl" || true)
release_A=$(grep -c '"state":"release".*"name":"A"' "$WORK/gtk.jsonl" || true)
[ "$press_a" = 1 ] && [ "$release_a" = 1 ] ||
    fail "keycode 38 did not report exactly one a press and release ($press_a/$release_a)"
[ "$press_A" = 1 ] && [ "$release_A" = 1 ] ||
    fail "Shift+38 did not report exactly one A press and release ($press_A/$release_A)"
[ "$(grep -c '"keycode":38' "$WORK/gtk.jsonl")" = 4 ] ||
    fail "keycode 38 produced extra events"
grep -q '"name":"Shift_L".*"shift":true' "$WORK/gtk.jsonl" ||
    fail "the shifted press did not carry the Shift modifier"

say "GTK3 keys under XKB: compare the decoded core forms with the frozen GTK3 reference"
wire_check gtk-core --reference "$REFERENCE" "$REFERENCE_CORE"

say "GTK3 keys under XKB: deactivate the seat and retire the surface"
driver_send "motion 700 150"
wait_for_line "$WORK/trace.jsonl" '"event":"seat","active":false'
wait_for_line "$WORK/native.jsonl" '"event":"focus","in":true'
stop_driver
stop_probe
sleep 0.3
retired_gtk_frame=$(capture 2)
"$EXDIR/ppm-check" "$retired_gtk_frame" 10 10 000000 8 ||
    fail "the retired GTK surface is still presented"
"$EXDIR/ppm-check" "$retired_gtk_frame" 700 150 1f7a1f 24 ||
    fail "the native surface was lost after the GTK close"
grep -q '"event":"frame_done".*"status":"STALE"' "$WORK/trace.jsonl" ||
    fail "a delivered frame was not returned STALE after retirement (C-18)"
stop_compositor
grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
    fail "the instance still had outstanding leases at teardown"
end_session

say "GTK3 keys under XKB: restart core-only, XKEYBOARD must be absent"
setup_work gtk3-keys-under-xkb-core
start_parent
start_compositor --extensions=core
start_wire
if has_extension XKEYBOARD; then
    fail "XKEYBOARD is advertised by the core-only profile"
fi
[ "$(DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" xdpyinfo | sed -n 's/^number of extensions: *//p')" = 0 ] ||
    fail "the core-only profile advertises extensions"
start_gtk_probe 15000
sleep 0.4
core_only_frame=$(capture 1)
"$EXDIR/ppm-check" "$core_only_frame" 10 10 1a80cc 24 ||
    fail "GTK3 did not draw on the core-only profile"
wire_check errors --reference "$REFERENCE" "$REFERENCE_CORE"
stop_probe
stop_compositor
end_session

say "GTK3 keys under XKB PASS"
