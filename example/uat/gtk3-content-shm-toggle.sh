#!/usr/bin/env sh
# TC-225 (AC-135): the GTK3 probe draws the same content with or
# without MIT-SHM.
#
# RENDER stays selected in both instances; the first enables `shm`, the second
# disables it.  The same probe content is compared in the presented frame, the
# wire shows discovery, and the close retires the surface.
set -eu

. "$(dirname "$0")/lib.sh"

build_probes

run_probe() {
    profile=$1
    name=$2
    expect_shm=$3
    setup_work "$name"
    say "GTK3 content SHM toggle: $name (extensions $profile)"
    start_parent
    start_compositor --extensions="$profile"
    start_wire
    start_gtk_probe 15000
    sleep 0.4
    frame=$(capture 1)
    "$EXDIR/ppm-check" "$frame" 10 10 1a80cc 24 ||
        fail "the GTK background differs in $name"
    "$EXDIR/ppm-check" "$frame" 80 60 e6331a 24 ||
        fail "the GTK rectangle differs in $name"
    wire_check render --expect on
    wire_check shm --expect "$expect_shm"
    stop_probe
    grep -q '"event":"frame_done".*"status":"STALE"' "$WORK/trace.jsonl" ||
        fail "a delivered frame was not returned STALE after retirement (C-18)"
    stop_compositor
    grep -q '"event":"xsv_destroy","status":"OK"' "$WORK/trace.jsonl" ||
        fail "the instance still had outstanding leases at teardown"
    end_session
}

run_probe "xkb,render,shm" gtk3-content-shm-toggle-shm on
run_probe "xkb,render" gtk3-content-shm-toggle-noshm off

say "GTK3 content SHM toggle PASS"
