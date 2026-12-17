#!/usr/bin/env sh
# Runs the G3 headless C-host acceptance carriers.  Each carrier installs the
# built libxserver.so into a clean directory, compiles tests/c/xsv_host.c
# against the public header, and runs one scenario without a Wayland session.
set -eu
cd "$(dirname "$0")/../.."
cargo build --quiet --offline -p xserver-abi
for script in \
    tests/acceptance/core-session/run.sh \
    tests/acceptance/abi-entry-points/run.sh \
    tests/acceptance/bounded-dispatch/run.sh \
    tests/acceptance/event-buffer-limits/run.sh \
    tests/acceptance/exact-capacity-frame/run.sh \
    tests/acceptance/stop-keeps-delivered-pixels/run.sh \
    tests/acceptance/fatal-teardown/run.sh \
    tests/acceptance/replacement-surface-tokens/run.sh \
    tests/acceptance/frame-format-and-damage/run.sh \
    tests/acceptance/stacking-and-grab-routing/run.sh \
    tests/acceptance/popup-retirement-revert/run.sh \
    tests/acceptance/full-queue-deactivation/run.sh \
    tests/acceptance/deactivation-period-isolation/run.sh \
    tests/acceptance/bounded-resources/run.sh \
    tests/acceptance/extension-selection/run.sh \
    tests/acceptance/pairing-xcb/run.sh \
    tests/acceptance/shape-demo/run.sh \
    tests/acceptance/render-demo/run.sh \
    tests/acceptance/xfixes-damage-uat/run.sh \
    tests/acceptance/host-window-operations/run.sh \
    tests/acceptance/xsettings-owner/run.sh; do
    echo "== $script =="
    "$script"
done
echo "all C-host acceptance cases passed"
