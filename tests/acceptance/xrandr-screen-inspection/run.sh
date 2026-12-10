#!/usr/bin/env sh
# Executable UAT carrier for TC-203/AC-123 real xrandr inspection of the configured screen.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/xrandr-screen-inspection.sh
