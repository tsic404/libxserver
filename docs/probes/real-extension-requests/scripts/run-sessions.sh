#!/usr/bin/env bash
# Re-run the real-client extension probe and rewrite the session traces.
#
# Requirements: Xvfb, x11trace (AUR xtrace), cc, pkg-config, gtk+-3.0,
# cairo, x11, xev, xinput, xrandr, xcompmgr.
#
# The display numbers are overridable so the script can run beside an existing
# X session. The committed traces are the reference for the line numbers in
# README.md; a fresh run produces equivalent sessions with different resource
# IDs, timestamps, and opcode numbering.
set -euo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
out=${OUT:-"$here/sessions"}
all_display=${ALL_DISPLAY:-:99}
restricted_display=${RESTRICTED_DISPLAY:-:98}
denied_display=${DENIED_DISPLAY:-:100}
denied_restricted_display=${DENIED_RESTRICTED_DISPLAY:-:101}

for display in "$all_display" "$restricted_display" "$denied_display" "$denied_restricted_display"; do
    if xdpyinfo -display "$display" >/dev/null 2>&1; then
        echo "display $display is already in use; set ALL_DISPLAY, RESTRICTED_DISPLAY," >&2
        echo "DENIED_DISPLAY, and DENIED_RESTRICTED_DISPLAY to free displays" >&2
        exit 1
    fi
done

build=$(mktemp -d)
xvfb_all=
xvfb_restricted=

cleanup() {
    if [ -n "$xvfb_all" ]; then kill "$xvfb_all" 2>/dev/null || true; fi
    if [ -n "$xvfb_restricted" ]; then kill "$xvfb_restricted" 2>/dev/null || true; fi
    rm -rf "$build"
}
trap cleanup EXIT

cc -O1 -o "$build/gtk_probe" "$here/clients/gtk_probe.c" $(pkg-config --cflags --libs gtk+-3.0)
cc -O1 -o "$build/cairo_probe" "$here/clients/cairo_probe.c" $(pkg-config --cflags --libs cairo x11)
cc -O1 -o "$build/xopen_probe" "$here/clients/xopen_probe.c" $(pkg-config --cflags --libs x11)

mkdir -p "$out"

Xvfb "$all_display" -screen 0 1024x768x24 -ac -nolisten tcp >/dev/null 2>&1 &
xvfb_all=$!
Xvfb "$restricted_display" -screen 0 1024x768x24 -ac -nolisten tcp \
    -extension RANDR -extension MIT-SHM -extension Composite >/dev/null 2>&1 &
xvfb_restricted=$!
sleep 1

trace() {
    local server=$1 fake=$2 file=$3
    shift 3
    x11trace -d "$server" -D "$fake" -n -s -o "$out/$file" -- "$@"
}

trace_denied() {
    local server=$1 fake=$2 file=$3
    shift 3
    x11trace -d "$server" -D "$fake" -n -s -e -o "$out/$file" -- "$@"
}

trace "$all_display" "$denied_display" xlib-baseline-xvfb-all.trace "$build/xopen_probe"
trace "$all_display" "$denied_display" gtk3-xvfb-all.trace "$build/gtk_probe"
trace "$all_display" "$denied_display" cairo-xvfb-all.trace "$build/cairo_probe"
trace "$all_display" "$denied_display" xinput-xvfb-all.trace xinput list
trace "$all_display" "$denied_display" xrandr-xvfb-all.trace xrandr --query

timeout 4 x11trace -d "$all_display" -D "$denied_display" -n -s \
    -o "$out/xev-xvfb-all.trace" -- xev -geometry 200x100 || true
timeout 4 x11trace -d "$all_display" -D "$denied_display" -n -s \
    -o "$out/xcompmgr-xvfb-all.trace" -- xcompmgr -a || true

trace "$restricted_display" "$denied_restricted_display" \
    gtk3-xvfb-no-randr-shm-composite.trace "$build/gtk_probe"
trace "$restricted_display" "$denied_restricted_display" \
    cairo-xvfb-no-mitshm.trace "$build/cairo_probe"

trace_denied "$all_display" "$denied_display" gtk3-all-extensions-denied.trace "$build/gtk_probe"
trace_denied "$all_display" "$denied_display" cairo-all-extensions-denied.trace "$build/cairo_probe"
trace_denied "$all_display" "$denied_display" xinput-all-extensions-denied.trace xinput list || true
timeout 4 x11trace -d "$all_display" -D "$denied_display" -n -s -e \
    -o "$out/xev-all-extensions-denied.trace" -- xev -geometry 100x80 || true
trace "$restricted_display" "$denied_restricted_display" \
    xcompmgr-xvfb-no-composite.trace xcompmgr -a || true
trace "$restricted_display" "$denied_restricted_display" \
    xrandr-xvfb-no-randr.trace xrandr --query || true

echo "wrote traces to $out"