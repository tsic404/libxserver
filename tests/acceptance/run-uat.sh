#!/usr/bin/env sh
# Runs the G4 real-compositor UAT carriers.  Unlike run-all.sh these need a
# nested Wayland session: weston 15.0.1 headless as the parent, wlroots 0.20.2
# for the example compositor (see example/deps.lock).
set -eu
cd "$(dirname "$0")/../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
for script in tests/acceptance/TC-34/run.sh tests/acceptance/TC-35/run.sh; do
    echo "== $script =="
    "$script"
done
echo "all UAT cases passed"
