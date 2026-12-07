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
for script in tests/acceptance/TC-34/run.sh tests/acceptance/TC-35/run.sh \
    tests/acceptance/TC-70/run.sh tests/acceptance/TC-161/run.sh \
    tests/acceptance/TC-185/run.sh tests/acceptance/TC-203/run.sh \
    tests/acceptance/TC-205/run.sh tests/acceptance/TC-225/run.sh \
    tests/acceptance/TC-226/run.sh tests/acceptance/TC-148/run.sh \
    tests/acceptance/TC-264/run.sh tests/acceptance/TC-209/run.sh \
    tests/acceptance/host-window-operations-session/run.sh; do
    echo "== $script =="
    "$script"
done
echo "all UAT cases passed"
