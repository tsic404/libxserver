#!/usr/bin/env sh
# TC-226, TC-227 (AC-136, AC-137): the cairo X11 probe draws the
# same scene through RENDER with and without MIT-SHM, then through the packed
# core fallback.
#
# The two RENDER runs compare content RGB; the core-only run uses a smaller
# scene that fits the request cap and must show packed core PutImage with no
# SHM or RENDER requests.  A client-generated Completion is distinguished from
# the server Completion in the wire log.  The final host stop makes the display
# unreachable.
set -eu

. "$(dirname "$0")/lib.sh"

build_probes

run_cairo() {
    profile=$1
    name=$2
    width=$3
    height=$4
    radius=$5
    start_x=$6
    start_y=$7
    expect_shm=$8
    setup_work "$name"
    say "cairo RENDER and core fallback: $name (extensions $profile, ${width}x${height})"
    start_parent
    start_compositor --extensions="$profile"
    start_wire
    start_cairo_probe --width "$width" --height "$height" --radius "$radius" \
        --hold-ms 4000
    sleep 0.3
    frame=$(capture 1)
    "$EXDIR/ppm-check" "$frame" "$start_x" "$start_y" 33b34c 8 ||
        fail "the cairo background differs in $name"
    "$EXDIR/ppm-check" "$frame" "$((width / 2))" "$((height / 2))" cc1966 8 ||
        fail "the cairo disc differs in $name"
    if [ "$profile" = core ]; then
        wire_check cairo-core
    else
        wire_check render --expect on
        wire_check shm --expect "$expect_shm"
        if [ "$expect_shm" = on ]; then
            wire_check synthetic-shm
        fi
    fi
    stop_probe
    grep -q '"event":"frame_done".*"status":"STALE"' "$WORK/trace.jsonl" ||
        fail "a delivered frame was not returned STALE after retirement (C-18)"
    stop_compositor
    end_session
}

run_cairo "xkb,render,shm" cairo-render-and-core-fallback-shm 320 240 70 10 10 on
run_cairo "xkb,render" cairo-render-and-core-fallback-noshm 320 240 70 10 10 off
run_cairo core cairo-core-fallback 96 64 16 2 2 off

if xdpyinfo >/dev/null 2>&1; then
    fail "the stopped host is still reachable"
fi

say "cairo RENDER and core fallback PASS"
