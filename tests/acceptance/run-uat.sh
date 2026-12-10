#!/usr/bin/env sh
# Runs the real-host UAT carriers.  Unlike run-all.sh these need a nested
# Wayland session: weston 15.0.1 headless as the parent, wlroots 0.20.2 for the
# example compositor (see example/deps.lock).  The real-client carriers also
# compile Xlib probes and call unmodified X11 tools, so they need gtk+-3.0,
# cairo-xlib, libXext, libXfixes, libXdamage, libXpresent, xeyes, xrandr and
# xdpyinfo on the host.
set -eu
cd "$(dirname "$0")/../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
for script in tests/acceptance/native-and-x11-scene/run.sh tests/acceptance/delayed-presentation-recovery/run.sh \
    tests/acceptance/xeyes-shape-outline/run.sh tests/acceptance/gtk3-keys-under-xkb/run.sh \
    tests/acceptance/present-pixmap-damage/run.sh tests/acceptance/xrandr-screen-inspection/run.sh \
    tests/acceptance/gtk3-randr-read-path/run.sh tests/acceptance/gtk3-content-shm-toggle/run.sh \
    tests/acceptance/cairo-render-and-core-fallback/run.sh tests/acceptance/xkb-discovery-native-client/run.sh \
    tests/acceptance/xdpyinfo-core-display/run.sh tests/acceptance/shaped-put-image-clipping/run.sh \
    tests/acceptance/host-window-operations-session/run.sh; do
    echo "== $script =="
    "$script"
done
echo "all UAT cases passed"
